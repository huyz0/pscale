//! Differential plan fuzzing (AC-66): random plans (filters, projections,
//! groupings with every aggregate, sorts, limits and joins of each kind)
//! over random tables with Postgres's edge values, run by the executor
//! and, rendered as one query each, by Postgres 17. Answers compare as in
//! the plan oracle. `fixtures/plan_fuzz.tsv` holds Postgres's answers for
//! seeds 0..`RECORDED` (`PSCALE_RECORD=1` with `PSCALE_PG17` re-records);
//! with `--ignored`, `PSCALE_FUZZ_SEEDS` more seeds run live.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{pg, plans};
use pscale_exec::expr::{AggExpr, AggFunc, Expr};
use pscale_exec::plan::{JoinKind, PhysicalPlan, SortKey, TableRef};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::{Rng, plan_sql, random_aggs, random_batch, random_expr, sql};
use pscale_exec::types::{Datum, Field, Schema, SqlType, TypeKind};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/plan_fuzz.tsv");
const RECORDED: u64 = 250;
const PLANS_PER_SEED: usize = 4;

/// Two random tables, `t` and `u`, each with a unique `id` first.
struct Case {
    t: (TableRef, Vec<Vec<Datum>>),
    u: (TableRef, Vec<Vec<Datum>>),
    plans: Vec<(PhysicalPlan, bool)>,
}

fn table(rng: &mut Rng, id: u64, name: &str, n: usize) -> (TableRef, Vec<Vec<Datum>>) {
    let (schema, batch) = random_batch(rng, n);
    let mut columns = vec![Field::new("id", SqlType::INT4, false)];
    columns.extend(schema);
    let rows = (0..n)
        .map(|i| {
            let mut r = vec![Datum::Int4(i as i32)];
            r.extend(batch.row(i));
            r
        })
        .collect();
    let t = TableRef {
        id,
        name: name.into(),
        columns,
        primary_key: vec![],
    };
    (t, rows)
}

/// Float and numeric values that compare equal but print differently
/// (`-0` and `0`, `1.0` and `1.00`, `1 mon` and `30 days`), and float sums, depend on the order
/// rows arrive in; Postgres may choose another order (a sort for
/// `DISTINCT`, another join order). Where it can, such columns stay out.
fn exact(ty: SqlType) -> bool {
    !matches!(
        ty.kind,
        TypeKind::Float4 | TypeKind::Float8 | TypeKind::Numeric | TypeKind::Interval
    )
}

const TYPES: [SqlType; 7] = [
    SqlType::BOOL,
    SqlType::INT4,
    SqlType::INT8,
    SqlType::FLOAT8,
    SqlType::NUMERIC,
    SqlType::TEXT,
    SqlType::DATE,
];

fn scan(t: &TableRef, rng: &mut Rng) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: (0..t.columns.len()).collect(),
        filter: rng
            .chance(2)
            .then(|| random_expr(rng, &t.columns, SqlType::BOOL, 2)),
    }
}

/// One random plan, and whether its order is fixed.
fn random_plan(rng: &mut Rng, t: &TableRef, u: &TableRef) -> (PhysicalPlan, bool) {
    let mut p = scan(t, rng);
    let mut ids = vec![0usize];
    let mut reordered = false;
    if rng.chance(2) {
        let right = scan(u, rng);
        let kind = rng.pick(&[
            JoinKind::Inner,
            JoinKind::Left,
            JoinKind::Semi,
            JoinKind::Anti,
        ]);
        let w = t.columns.len();
        let both: Schema = t.columns.iter().chain(&u.columns).cloned().collect();
        let residual = rng
            .chance(3)
            .then(|| random_expr(rng, &both, SqlType::BOOL, 1));
        p = if rng.chance(4) {
            PhysicalPlan::NestedLoopJoin {
                left: Box::new(p),
                right: Box::new(right),
                kind,
                predicate: residual,
            }
        } else {
            // A key column of one type on both sides, skipping `id`.
            let c = 1 + rng.below(w as u64 - 1) as usize;
            PhysicalPlan::HashJoin {
                left: Box::new(p),
                right: Box::new(right),
                kind,
                keys: vec![(Expr::col(c), Expr::col(c))],
                residual,
            }
        };
        if matches!(kind, JoinKind::Inner | JoinKind::Left) {
            ids.push(w);
        }
        reordered = true;
    }
    let schema = p.schema().expect("types");
    if rng.chance(3) {
        p = PhysicalPlan::Filter {
            input: Box::new(p),
            predicate: random_expr(rng, &schema, SqlType::BOOL, 2),
        };
    }
    if rng.chance(3) {
        // Grouped: the ids are gone, so no limit after it.
        let mut keys: Vec<Expr> = (0..rng.below(3))
            .map(|_| Expr::col(1 + rng.below(schema.len() as u64 - 1) as usize))
            .collect();
        let mut aggs = random_aggs(rng, &schema);
        if reordered || aggs.iter().any(|a| a.distinct) {
            let keep = |e: &Expr| e.ty(&schema).is_ok_and(exact);
            keys.retain(|k: &Expr| keep(k));
            aggs.retain(|a: &AggExpr| a.arg.as_ref().is_none_or(keep));
        }
        if aggs.is_empty() && keys.is_empty() {
            aggs.push(AggExpr::new(AggFunc::CountStar, None));
        }
        let p = PhysicalPlan::HashAggregate {
            input: Box::new(p),
            group_by: keys.into_iter().map(|k| (k, "g".into())).collect(),
            aggs: aggs.into_iter().map(|a| (a, "a".into())).collect(),
        };
        return (p, false);
    }
    if rng.chance(3) {
        let n = 1 + rng.below(3);
        let mut exprs: Vec<(Expr, String)> =
            ids.iter().map(|&i| (Expr::col(i), "id".into())).collect();
        for _ in 0..n {
            let ty = rng.pick(&TYPES);
            exprs.push((random_expr(rng, &schema, ty, 2), "x".into()));
        }
        ids = (0..ids.len()).collect();
        p = PhysicalPlan::Project {
            input: Box::new(p),
            exprs,
        };
    }
    if rng.chance(2) {
        // Ordered by some columns, then the ids: a total order.
        let s = p.schema().expect("types");
        let mut keys: Vec<SortKey> = (0..rng.below(3))
            .map(|_| SortKey {
                expr: Expr::col(rng.below(s.len() as u64) as usize),
                descending: rng.chance(2),
                nulls_first: rng.chance(2),
            })
            .collect();
        keys.extend(ids.iter().map(|&i| SortKey::asc(Expr::col(i))));
        p = PhysicalPlan::Sort {
            input: Box::new(p),
            keys,
        };
        if rng.chance(2) {
            p = PhysicalPlan::Limit {
                input: Box::new(p),
                // `LIMIT` three times in four, else only `OFFSET`.
                limit: (!rng.chance(4)).then(|| Expr::lit(Datum::Int8(rng.below(8) as i64))),
                offset: rng
                    .chance(2)
                    .then(|| Expr::lit(Datum::Int8(rng.below(5) as i64))),
            };
        }
        return (p, true);
    }
    (p, false)
}

fn case(seed: u64) -> Case {
    let mut rng = Rng::new(seed);
    let n = |rng: &mut Rng| match rng.below(10) {
        0 => 0,
        1 => 100 + rng.below(100) as usize,
        _ => rng.below(25) as usize,
    };
    let (nt, nu) = (n(&mut rng), n(&mut rng));
    let t = table(&mut rng, 1, "t", nt);
    let u = table(&mut rng, 2, "u", nu);
    let plans = (0..PLANS_PER_SEED)
        .map(|_| random_plan(&mut rng, &t.0, &u.0))
        .collect();
    Case { t, u, plans }
}

fn setup(c: &Case) -> String {
    // `sql::table` adds a leading `rid`; the plans name columns.
    sql::table("t", &c.t.0.columns, &c.t.1) + &sql::table("u", &c.u.0.columns, &c.u.1)
}

fn theirs(conn: &str, seeds: std::ops::Range<u64>) -> Vec<String> {
    let mut out = Vec::new();
    for seed in seeds {
        let c = case(seed);
        let named: Vec<(String, &PhysicalPlan, bool)> = c
            .plans
            .iter()
            .enumerate()
            .map(|(i, (p, o))| (format!("p{i}"), p, *o))
            .collect();
        let answers = plans::theirs(conn, &setup(&c), &named);
        out.extend((0..c.plans.len()).map(|i| answers[&format!("p{i}")].clone()));
    }
    out
}

/// Plans compared, the explained differences by reason, and the rest.
type Compared = (usize, BTreeMap<&'static str, usize>, Vec<String>);

/// Where Postgres's answers for a plan's join inputs, each read whole,
/// come from: a live server, or the recorded plans (by number) with an
/// input that raises, and its code.
enum Inputs<'a> {
    Live(&'a str),
    Recorded(&'a BTreeSet<(usize, String, usize)>),
}

/// `inputs` lets a difference be checked against the plan's join inputs.
fn compare(seeds: std::ops::Range<u64>, answers: &[String], inputs: &Inputs<'_>) -> Compared {
    let (mut cases, mut explained, mut diffs) = (0, BTreeMap::new(), Vec::new());
    let mut at = 0;
    for seed in seeds {
        let c = case(seed);
        let mut src = MemSource::new();
        src.insert(&c.t.0, &c.t.1).expect("t encodes");
        src.insert(&c.u.0, &c.u.1).expect("u encodes");
        for (p, ordered) in &c.plans {
            let want = &answers[at];
            at += 1;
            cases += 1;
            let (got, message) = plans::ours(p, *ordered, &src);
            if &got == want {
                continue;
            }
            // The executor's numeric is an i128 (OQ-53).
            if message == "value overflows numeric format" {
                *explained.entry("numeric past 38 digits").or_insert(0) += 1;
                continue;
            }
            // Both failed, on different rows first: Postgres may evaluate
            // rows or conditions in another order, and which error comes
            // first is unspecified. The result types still agree.
            let code = |a: &str| a.split_once("\tERROR ").map(|(_, c)| c.to_string());
            let types = |a: &str| a.split_once('\t').map(|(t, _)| t.to_string());
            if let (Some(a), Some(b)) = (code(&got), code(want))
                && types(&got) == types(want)
            {
                let why = if a == b {
                    "both raised"
                } else {
                    "both raised, codes differ"
                };
                *explained.entry(why).or_insert(0) += 1;
                continue;
            }
            // One side raised where the other did not, and a join input
            // read whole raises that code on both engines: they read it to
            // different depths. Postgres picks by cost which side to read
            // first (and skips the other when that one is empty), and reads
            // a nested loop's inner rows one at a time, stopping at a semi
            // join's first match, where the executor reads the left side
            // first and filters whole batches. Either is a valid evaluation
            // order.
            if let (Some(c), None) | (None, Some(c)) = (code(&got), code(want))
                && ours_raise(&c, p, &src)
                    .into_iter()
                    .any(|input| match inputs {
                        Inputs::Live(conn) => {
                            theirs_raise(conn, &c, p, &setup(&case(seed))).contains(&input)
                        }
                        Inputs::Recorded(set) => set.contains(&(at - 1, c.clone(), input)),
                    })
            {
                *explained
                    .entry("join input read to another depth")
                    .or_insert(0) += 1;
                continue;
            }
            diffs.push(format!(
                "seed {seed}: {}\n  postgres: {want}\n  pscale:   {got} {message}",
                plan_sql::plan(p).unwrap_or_default()
            ));
        }
    }
    (cases, explained, diffs)
}

fn raises(answer: &str, code: &str) -> bool {
    answer.ends_with(&format!("\tERROR {code}"))
}

/// Which join inputs of `p`, read whole, raise `code` on the executor.
fn ours_raise(code: &str, p: &PhysicalPlan, src: &MemSource) -> Vec<usize> {
    let inputs = join_inputs(p).into_iter().enumerate();
    inputs
        .filter(|(_, j)| raises(&plans::ours(j, false, src).0, code))
        .map(|(i, _)| i)
        .collect()
}

/// The same on Postgres; `setup` makes the plan's tables there.
fn theirs_raise(conn: &str, code: &str, p: &PhysicalPlan, setup: &str) -> Vec<usize> {
    let named: Vec<(String, &PhysicalPlan, bool)> = join_inputs(p)
        .iter()
        .enumerate()
        .map(|(i, j)| (format!("j{i}"), *j, false))
        .collect();
    let theirs = plans::theirs(conn, setup, &named);
    (0..named.len())
        .filter(|i| {
            theirs
                .get(&format!("j{i}"))
                .is_some_and(|a| raises(a, code))
        })
        .collect()
}

/// The recorded plans that the executor answers with an error and
/// Postgres does not, where Postgres raises it for a join input.
fn raising_inputs(conn: &str, answers: &[String]) -> Vec<(usize, String, usize)> {
    let mut out = Vec::new();
    for seed in 0..RECORDED {
        let c = case(seed);
        let mut src = MemSource::new();
        src.insert(&c.t.0, &c.t.1).expect("t encodes");
        src.insert(&c.u.0, &c.u.1).expect("u encodes");
        for (i, (p, ordered)) in c.plans.iter().enumerate() {
            let at = seed as usize * PLANS_PER_SEED + i;
            let got = plans::ours(p, *ordered, &src).0;
            if let Some((_, code)) = got.split_once("\tERROR ")
                && !answers[at].contains("\tERROR ")
            {
                let inputs = theirs_raise(conn, code, p, &setup(&c));
                out.extend(inputs.into_iter().map(|i| (at, code.to_string(), i)));
            }
        }
    }
    out
}

/// The digests of the plans' SQL, in `theirs`'s order.
fn digests(seeds: std::ops::Range<u64>) -> Vec<String> {
    seeds
        .flat_map(|s| case(s).plans.into_iter().map(|(p, _)| plans::digest(&p)))
        .collect()
}

/// Every join's inputs in `p`.
fn join_inputs(p: &PhysicalPlan) -> Vec<&PhysicalPlan> {
    let mut out = Vec::new();
    let mut stack = vec![p];
    while let Some(p) = stack.pop() {
        match p {
            PhysicalPlan::HashJoin { left, right, .. }
            | PhysicalPlan::NestedLoopJoin { left, right, .. } => {
                out.extend([&**left, &**right]);
                stack.extend([&**left, &**right]);
            }
            PhysicalPlan::Filter { input, .. }
            | PhysicalPlan::Project { input, .. }
            | PhysicalPlan::HashAggregate { input, .. }
            | PhysicalPlan::Sort { input, .. }
            | PhysicalPlan::Limit { input, .. } => stack.push(input),
            _ => {}
        }
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

#[test]
fn plans_match_recorded_postgres() {
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let mut file = String::from(
            "# Recorded from Postgres 17 by crates/exec/tests/plan_fuzz.rs (PSCALE_RECORD=1):\n# plan<TAB>digest of its SQL<TAB>answer (see tests/common/plans.rs).\n# !plan<TAB>code<TAB>input: that join input of the plan, read whole, raises the code.\n",
        );
        let answers = theirs(&conn, 0..RECORDED);
        for (i, (d, a)) in digests(0..RECORDED).iter().zip(&answers).enumerate() {
            file.push_str(&format!("{i}\t{d}\t{}\n", esc(a)));
        }
        for (at, code, input) in raising_inputs(&conn, &answers) {
            file.push_str(&format!("!{at}\t{code}\t{input}\n"));
        }
        std::fs::write(FIXTURE, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(FIXTURE)
        .expect("fixtures/plan_fuzz.tsv: record it with PSCALE_RECORD=1");
    let recorded: BTreeMap<usize, (String, String)> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (i, rest) = l.split_once('\t')?;
            let (d, a) = rest.split_once('\t')?;
            Some((i.parse().ok()?, (d.to_string(), unesc(a))))
        })
        .collect();
    let (sqls, answers): (Vec<String>, Vec<String>) = recorded.into_values().unzip();
    assert!(
        sqls == digests(0..RECORDED),
        "a plan's SQL changed: re-record"
    );
    assert_eq!(
        answers.len(),
        RECORDED as usize * PLANS_PER_SEED,
        "re-record"
    );
    let raising = file
        .lines()
        .filter_map(|l| {
            let mut fields = l.strip_prefix('!')?.split('\t');
            let (at, code, input) = (fields.next()?, fields.next()?, fields.next()?);
            Some((at.parse().ok()?, code.to_string(), input.parse().ok()?))
        })
        .collect();
    let (cases, explained, diffs) = compare(0..RECORDED, &answers, &Inputs::Recorded(&raising));
    assert!(
        diffs.is_empty(),
        "{} of {cases} differ (explained: {explained:?}):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}

#[test]
#[ignore = "needs Postgres 17: PSCALE_PG17"]
#[expect(
    clippy::print_stderr,
    reason = "a manual oracle run reports what differed and its counts"
)]
fn plans_match_live_postgres() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let n: u64 = std::env::var("PSCALE_FUZZ_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let from: u64 = std::env::var("PSCALE_FUZZ_FROM")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(RECORDED);
    let seeds = from..from + n;
    let answers = theirs(&conn, seeds.clone());
    let (cases, explained, diffs) = compare(seeds, &answers, &Inputs::Live(&conn));
    for d in diffs.iter().take(20) {
        eprintln!("{d}");
    }
    eprintln!(
        "{cases} plans, explained {explained:?}, {} differ",
        diffs.len()
    );
    assert!(diffs.is_empty());
}
