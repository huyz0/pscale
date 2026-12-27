//! Ternary logic partitioning and non-optimising reference engine construction (AC-39) over
//! generated predicates on the result corpus's table: the rows of `WHERE p`, `WHERE NOT p` and
//! `WHERE p IS NULL` partition the table, and `WHERE p` keeps exactly the rows whose `p`,
//! evaluated as a projection, is true. Plans rotate through the `enable_*` settings, so the
//! index, key and scan paths each meet every predicate shape. A second run filters
//! `t LEFT JOIN u`, where predicates on `u` decide whether the outer join may be reduced and
//! where each conjunct may be pushed.

#[path = "support/corpus.rs"]
#[allow(
    dead_code,
    reason = "these tests read the corpus, not the difference registry"
)]
mod corpus;
#[path = "support/refeval.rs"]
mod refeval;
#[path = "support/resultkit.rs"]
#[allow(dead_code, reason = "the result oracle uses the rest")]
mod resultkit;

use std::io::Write as _;

use pscale_sql::plan::PlanSettings;
use resultkit::{TextRow, execute, sorted, text};

/// Predicates generated over `t`.
const PREDICATES: usize = 10_000;
/// Predicates generated over `t LEFT JOIN u`.
const JOIN_PREDICATES: usize = 2_000;

/// A predicate generator: its state, and whether `u`'s columns are in scope.
struct Gen(u64, bool);

impl Gen {
    fn next(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize
    }

    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.next() % xs.len()]
    }

    /// A comparison, null test, `IN`, `BETWEEN`, `LIKE` or boolean over one column.
    fn atom(&mut self) -> String {
        const OPS: &[&str] = &["=", "<>", "<", "<=", ">", ">="];
        let op = self.pick(OPS);
        if self.1 && self.next().is_multiple_of(2) {
            return match self.next() % 4 {
                0 => format!("x {op} {}", self.pick(&["1", "2", "a", "null"])),
                1 => format!("y {op} {}", self.pick(&["'one'", "'two'", "c"])),
                2 => format!(
                    "{} is {}null",
                    self.pick(&["x", "y", "z"]),
                    self.pick(&["", "not "])
                ),
                _ => format!("coalesce(z, {}) {op} 10", self.pick(&["0", "b", "null"])),
            };
        }
        match self.next() % 14 {
            0 => format!("a {op} {}", self.pick(&["0", "1", "5", "10", "11", "null"])),
            1 => format!(
                "b {op} {}",
                self.pick(&["-1", "10", "20", "30", "2147483647", "-2147483648", "null"])
            ),
            2 => format!(
                "c {op} {}",
                self.pick(&["'apple'", "''", "'b'", "'Apple'", "null"])
            ),
            3 => format!(
                "d {op} {}",
                self.pick(&["0", "1.5", "-2.25", "99999999.99"])
            ),
            4 => format!("e {op} {}", self.pick(&["0", "1.5", "'NaN'", "-1e-300"])),
            5 => format!(
                "g {op} {}",
                self.pick(&["'2024-01-01'", "'2000-01-01'", "'0001-01-01'"])
            ),
            6 => format!(
                "h {op} {}",
                self.pick(&["0", "100", "-9223372036854775808"])
            ),
            7 => format!(
                "{} {op} {}",
                self.pick(&["a", "b"]),
                self.pick(&["a", "b", "b / 2"])
            ),
            8 => format!(
                "{} is {}null",
                self.pick(&["a", "b", "c", "d", "e", "f", "g", "h"]),
                self.pick(&["", "not "])
            ),
            9 => format!(
                "{} in ({})",
                self.pick(&["a", "b"]),
                self.pick(&["1, 2", "10, 20, null", "30", "a, 3"])
            ),
            10 => format!(
                "b {}between {} and {}",
                self.pick(&["", "not "]),
                self.pick(&["0", "10", "null"]),
                self.pick(&["20", "30", "2147483647"])
            ),
            11 => format!(
                "c {}like {}",
                self.pick(&["", "not "]),
                self.pick(&["'a%'", "'%an%'", "'_'", "''"])
            ),
            12 => format!(
                "f{}",
                self.pick(&["", " is true", " is not false", " is unknown", " = true"])
            ),
            _ => format!("coalesce(b, {}) {op} 10", self.pick(&["0", "a", "null"])),
        }
    }

    fn predicate(&mut self, depth: u32) -> String {
        if depth == 0 || self.next().is_multiple_of(3) {
            return self.atom();
        }
        match self.next() % 4 {
            3 => format!(
                "({}) is {}",
                self.predicate(depth - 1),
                self.pick(&["true", "false", "not true", "not false", "unknown"])
            ),
            0 => format!(
                "({} and {})",
                self.predicate(depth - 1),
                self.predicate(depth - 1)
            ),
            1 => format!(
                "({} or {})",
                self.predicate(depth - 1),
                self.predicate(depth - 1)
            ),
            _ => format!("not ({})", self.predicate(depth - 1)),
        }
    }
}

fn settings(i: usize) -> PlanSettings {
    PlanSettings {
        indexscan: i & 1 != 0,
        seqscan: i & 2 != 0,
        hashjoin: true,
        nestloop: true,
        feedback: true,
        join_order: None,
        fragments: true,
    }
}

#[test]
fn partitions_and_projections_agree() {
    check("t", PREDICATES, false);
}

#[test]
fn partitions_and_projections_agree_over_an_outer_join() {
    check("t left join u on a = x", JOIN_PREDICATES, true);
}

fn check(from: &str, predicates: usize, join: bool) {
    let (c, base) = resultkit::base();
    let mut g = Gen(0x5eed, join);
    let (mut checked, mut errored, mut failures) = (0usize, 0usize, Vec::new());
    let run = |sql: &str, s: &PlanSettings| -> Option<Vec<TextRow>> {
        let mut tables = base.clone();
        execute(&c.catalog, &mut tables, sql, s)
            .ok()
            .map(|(_, rows)| text(&rows))
    };
    let Some(all) = run(&format!("select * from {from}"), &PlanSettings::default()) else {
        panic!("the table reads")
    };
    for i in 0..predicates {
        let p = g.predicate(3);
        let s = settings(i);
        let parts = [
            format!("select * from {from} where {p}"),
            format!("select * from {from} where not ({p})"),
            format!("select * from {from} where ({p}) is null"),
        ];
        let got: Option<Vec<Vec<TextRow>>> = parts.iter().map(|q| run(q, &s)).collect();
        let projected = run(&format!("select ({p}) is true from {from}"), &s);
        let (Some(got), Some(projected)) = (got, projected) else {
            errored += 1;
            continue;
        };
        checked += 1;
        let union = sorted(got.concat());
        if union != sorted(all.clone()) {
            failures.push(format!(
                "TLP {p} ({s:?}): {} rows, table {}",
                union.len(),
                all.len()
            ));
        }
        let trues = projected
            .iter()
            .filter(|r| r.first().cloned().flatten().as_deref() == Some("t"))
            .count();
        if trues != got[0].len() {
            failures.push(format!(
                "NoREC {p} ({s:?}): WHERE keeps {}, projection {trues}",
                got[0].len()
            ));
        }
    }
    let summary = format!(
        "TLP/NoREC over {from}: {checked} predicates checked, {errored} raised an error, {} failed",
        failures.len()
    );
    let _ = writeln!(std::io::stderr(), "{summary}");
    assert!(checked >= predicates * 9 / 10, "{summary}");
    assert!(failures.is_empty(), "{summary}:\n{}", failures.join("\n"));
}
