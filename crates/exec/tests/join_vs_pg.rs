//! Joins against Postgres 17: two random tables `l` and `r` (every
//! executed type, nulls, edge values; half of `r`'s keys copied from `l`
//! so that rows match), one or two key columns of one type, and a
//! residual of cross-side comparisons that cannot raise, as inner, left,
//! full, semi (`EXISTS`) and anti (`NOT EXISTS`) joins. Each runs as a
//! `HashJoin` and as a `NestedLoopJoin`; rows are compared as sorted text.
//! Postgres's answers for seeds 0..`RECORDED` are in `fixtures/join.tsv`;
//! `PSCALE_RECORD=1` with `PSCALE_PG17` re-records them, and with
//! `--ignored` `PSCALE_FUZZ_SEEDS` more seeds run live.

mod common;

use std::collections::BTreeMap;

use common::pg;
use pscale_exec::batch::Batch;
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::{JoinKind, PhysicalPlan, TableRef};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::{Rng, random_batch, sql};
use pscale_exec::types::{Datum, Field};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/join.tsv");
const RECORDED: u64 = 250;
const KINDS: [JoinKind; 5] = [
    JoinKind::Inner,
    JoinKind::Left,
    JoinKind::Full,
    JoinKind::Semi,
    JoinKind::Anti,
];

struct Case {
    l: Vec<Field>,
    r: Vec<Field>,
    lrows: Vec<Vec<Datum>>,
    rrows: Vec<Vec<Datum>>,
    /// Key column pairs, by column number on each side.
    keys: Vec<(usize, usize)>,
    /// Over `l`'s columns then `r`'s.
    residual: Option<Expr>,
}

fn rows(b: &Batch, n: usize) -> Vec<Vec<Datum>> {
    (0..n).map(|i| b.row(i)).collect()
}

fn case(seed: u64) -> Case {
    let mut rng = Rng::new(seed);
    let size = |rng: &mut Rng| match seed % 10 {
        0 => rng.below(2) as usize,
        1 => 300 + rng.below(300) as usize,
        _ => rng.below(30) as usize,
    };
    let (ln, rn) = (size(&mut rng), size(&mut rng));
    let (l, lb) = random_batch(&mut rng, ln);
    let (mut r, rb) = random_batch(&mut rng, rn);
    for f in &mut r {
        f.name = format!("r_{}", f.name);
    }
    let lrows = rows(&lb, ln);
    let mut rrows = rows(&rb, rn);
    let w = l.len();
    let first = rng.below(w as u64) as usize;
    let mut keys = vec![(first, first)];
    if rng.chance(3) {
        let second = rng.below(w as u64) as usize;
        if second != first {
            keys.push((second, second));
        }
    }
    if !lrows.is_empty() {
        for row in &mut rrows {
            if rng.chance(2) {
                let from = &lrows[rng.below(lrows.len() as u64) as usize];
                for &(a, b) in &keys {
                    row[b] = from[a].clone();
                }
            }
        }
    }
    // Comparisons between same-typed columns across the sides: no row
    // raises, so the answer does not depend on which pairs a plan tests.
    let cmp = |rng: &mut Rng| {
        let c = rng.below(w as u64) as usize;
        let op = rng.pick(&[
            BinaryOp::Lt,
            BinaryOp::Ne,
            BinaryOp::Ge,
            BinaryOp::IsDistinctFrom,
        ]);
        Expr::col(c).binary(op, Expr::col(w + c))
    };
    let residual = match rng.below(4) {
        0 | 1 => None,
        2 => Some(cmp(&mut rng)),
        _ => Some(Expr::Or(vec![cmp(&mut rng), cmp(&mut rng)])),
    };
    Case {
        l,
        r,
        lrows,
        rrows,
        keys,
        residual,
    }
}

fn query_sql(c: &Case, kind: JoinKind) -> String {
    let both: Vec<Field> = c.l.iter().chain(&c.r).cloned().collect();
    let w = c.l.len();
    let mut on: Vec<String> = c
        .keys
        .iter()
        .map(|&(a, b)| format!("\"{}\" = \"{}\"", c.l[a].name, c.r[b].name))
        .collect();
    if let Some(f) = &c.residual {
        on.push(sql::expr(f, &both, &[]));
    }
    let on = on.join(" AND ");
    let shown = match kind {
        JoinKind::Inner | JoinKind::Left | JoinKind::Full => &both[..],
        _ => &both[..w],
    };
    let cols: Vec<String> = shown
        .iter()
        .map(|f| format!("coalesce((\"{}\")::text, '\\N')", f.name))
        .collect();
    let select = format!("SELECT concat_ws('|', {}) FROM l", cols.join(", "));
    match kind {
        JoinKind::Inner => format!("{select} JOIN r ON {on}"),
        JoinKind::Left => format!("{select} LEFT JOIN r ON {on}"),
        JoinKind::Full => format!("{select} FULL JOIN r ON {on}"),
        JoinKind::Semi => format!("{select} WHERE EXISTS (SELECT 1 FROM r WHERE {on})"),
        JoinKind::Anti => format!("{select} WHERE NOT EXISTS (SELECT 1 FROM r WHERE {on})"),
        JoinKind::NotIn => unreachable!("not one of the kinds drawn"),
    }
}

fn table_ref(id: u64, name: &str, schema: &[Field]) -> TableRef {
    TableRef {
        alias: None,
        id,
        name: name.into(),
        columns: schema.to_vec(),
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    }
}

fn text(rows: Result<Vec<Vec<Datum>>, pscale_exec::ExecError>) -> String {
    match rows {
        Err(e) => format!("ERROR {}", e.state.code()),
        Ok(rows) => {
            let mut lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|d| {
                            let mut s = String::new();
                            if d.is_null() {
                                s.push_str("\\N");
                            } else {
                                ops::to_text(d, Default::default(), &mut s);
                            }
                            s
                        })
                        .collect::<Vec<_>>()
                        .join("|")
                })
                .collect();
            lines.sort();
            digest(lines.join("\u{1e}"))
        }
    }
}

/// The executor's answers: hash join, then nested loop.
fn ours(c: &Case, kind: JoinKind) -> [String; 2] {
    let (lt, rt) = (table_ref(1, "l", &c.l), table_ref(2, "r", &c.r));
    let mut src = MemSource::new();
    src.insert(&lt, &c.lrows).expect("rows encode");
    src.insert(&rt, &c.rrows).expect("rows encode");
    let scan = |t: &TableRef| {
        Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: (0..t.columns.len()).collect(),
            filter: None,
        })
    };
    let w = c.l.len();
    let hash = PhysicalPlan::HashJoin {
        left: scan(&lt),
        right: scan(&rt),
        kind,
        keys: c
            .keys
            .iter()
            .map(|&(a, b)| (Expr::col(a), Expr::col(b)))
            .collect(),
        residual: c.residual.clone(),
    };
    let mut on: Vec<Expr> = c
        .keys
        .iter()
        .map(|&(a, b)| Expr::col(a).binary(BinaryOp::Eq, Expr::col(w + b)))
        .collect();
    on.extend(c.residual.clone());
    let nested = PhysicalPlan::NestedLoopJoin {
        left: scan(&lt),
        right: scan(&rt),
        kind,
        predicate: Some(Expr::And(on)),
    };
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    [&hash, &nested].map(|p| text(build(p, &budget).and_then(|mut op| collect(op.as_mut(), &cx))))
}

fn theirs(conn: &str, seeds: std::ops::Range<u64>) -> Vec<String> {
    let mut answers = Vec::new();
    for seed in seeds {
        let c = case(seed);
        let mut script = String::from(pg::RUNNER);
        script.push_str("SET extra_float_digits = 1;\n");
        script.push_str(&sql::table("l", &c.l, &c.lrows));
        script.push_str(&sql::table("r", &c.r, &c.rrows));
        for (i, kind) in KINDS.iter().enumerate() {
            script.push_str(&format!(
                "SELECT '#{i}';\nSELECT * FROM pg_temp.run({});\n",
                pg::quote(&query_sql(&c, *kind))
            ));
        }
        let out = pg::run(conn, &script);
        let mut blocks: Vec<Vec<String>> = Vec::new();
        for line in out.lines() {
            if line.starts_with('#') {
                blocks.push(Vec::new());
            } else if let Some(b) = blocks.last_mut() {
                b.push(line.to_string());
            }
        }
        assert_eq!(blocks.len(), KINDS.len(), "seed {seed}: output blocks");
        for mut b in blocks {
            match b.iter().find(|l| l.starts_with("ERROR ")) {
                Some(e) => answers.push(e.clone()),
                None => {
                    b.sort();
                    answers.push(digest(b.join("\u{1e}")));
                }
            }
        }
    }
    answers
}

fn compare(seeds: std::ops::Range<u64>, answers: &[String]) -> (usize, Vec<String>) {
    let (mut cases, mut diffs) = (0, Vec::new());
    let mut at = 0;
    for seed in seeds {
        let c = case(seed);
        for kind in KINDS {
            let want = &answers[at];
            at += 1;
            cases += 1;
            for (name, got) in ["hash", "nested loop"].iter().zip(ours(&c, kind)) {
                if &got != want {
                    diffs.push(format!(
                        "seed {seed} {name}: {}\n  postgres: {want}\n  pscale:   {got}",
                        query_sql(&c, kind)
                    ));
                }
            }
        }
    }
    (cases, diffs)
}

/// An answer as recorded: itself, or past 512 bytes its length and FNV-1a
/// hash, so the fixture stays small.
fn digest(a: String) -> String {
    if a.len() <= 512 {
        return a;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in a.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("#{} bytes, fnv {h:016x}", a.len())
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn joins_match_recorded_postgres() {
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let answers = theirs(&conn, 0..RECORDED);
        let mut file = String::from(
            "# Recorded from Postgres 17 by crates/exec/tests/join_vs_pg.rs (PSCALE_RECORD=1):\n# case<TAB>sorted rows joined by U+001E, or ERROR <sqlstate>.\n",
        );
        for (i, a) in answers.iter().enumerate() {
            file.push_str(&format!("{i}\t{}\n", esc(a)));
        }
        std::fs::write(FIXTURE, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(FIXTURE)
        .expect("fixtures/join.tsv: record it with PSCALE_RECORD=1");
    let recorded: BTreeMap<usize, String> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (i, a) = l.split_once('\t')?;
            Some((i.parse().ok()?, unesc(a)))
        })
        .collect();
    let answers: Vec<String> = recorded.into_values().collect();
    assert_eq!(answers.len(), RECORDED as usize * KINDS.len(), "re-record");
    let (cases, diffs) = compare(0..RECORDED, &answers);
    assert!(
        diffs.is_empty(),
        "{} of {cases} differ:\n{}",
        diffs.len(),
        diffs
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
#[ignore = "needs Postgres 17: PSCALE_PG17"]
#[expect(
    clippy::print_stderr,
    reason = "a manual oracle run reports what differed and its counts"
)]
fn joins_match_live_postgres() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let n: u64 = std::env::var("PSCALE_FUZZ_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let seeds = RECORDED..RECORDED + n;
    let answers = theirs(&conn, seeds.clone());
    let (cases, diffs) = compare(seeds, &answers);
    for d in diffs.iter().take(20) {
        eprintln!("{d}");
    }
    eprintln!("{cases} queries, {} differ", diffs.len());
    assert!(diffs.is_empty());
}
