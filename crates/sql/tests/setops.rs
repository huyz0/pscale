//! Random set operations against a model that counts rows by hand (AC-350), as they stand and
//! under a condition that the planner moves into their members (AC-351).

use std::collections::BTreeMap;

use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;
use pscale_sql::plan::{PlanSettings, plan_with};
use pscale_sql::{MemCatalog, Settings, bind_sql};

type Row = (Option<i32>, Option<i32>);
/// How often each row is there.
type Rows = BTreeMap<Row, usize>;

const TREES: u64 = 1_000;

/// A query of a few rows, or of two such queries: its text and what it gives.
fn tree(rng: &mut Rng, depth: u32) -> (String, Rows) {
    if depth == 0 || rng.chance(4) {
        return leaf(rng);
    }
    let ((l, a), (r, b)) = (tree(rng, depth - 1), tree(rng, depth - 1));
    let all = rng.chance(2);
    let op = rng.pick(&["union", "intersect", "except"]);
    let mut rows = Rows::new();
    for row in a.keys().chain(b.keys()) {
        let of = |r: &Rows| r.get(row).copied().unwrap_or(0);
        let (l, r) = (of(&a), of(&b));
        let n = match (op, all) {
            ("union", true) => l + r,
            ("union", false) => 1,
            ("intersect", true) => l.min(r),
            ("intersect", false) => usize::from(l > 0 && r > 0),
            (_, true) => l.saturating_sub(r),
            (_, false) => usize::from(l > 0 && r == 0),
        };
        if n > 0 {
            rows.insert(*row, n);
        }
    }
    let all = if all { " all" } else { "" };
    (format!("({l}) {op}{all} ({r})"), rows)
}

fn leaf(rng: &mut Rng) -> (String, Rows) {
    let one = |rng: &mut Rng| (!rng.chance(4)).then(|| i32::try_from(rng.below(3)).expect("small"));
    let rows: Vec<Row> = (0..1 + rng.below(7))
        .map(|_| (one(rng), one(rng)))
        .collect();
    let show = |v: Option<i32>| v.map_or("null".to_owned(), |v| v.to_string());
    let list: Vec<String> = rows
        .iter()
        .map(|(a, b)| format!("({}, {})", show(*a), show(*b)))
        .collect();
    let values = format!("values {}, (null::int, null::int)", list.join(", "));
    let mut count = Rows::new();
    for r in rows {
        *count.entry(r).or_default() += 1;
    }
    // A member that has rows of its own type, one that is cast, and one with a filter.
    match rng.below(3) {
        0 => {
            *count.entry((None, None)).or_default() += 1;
            (values, count)
        }
        1 => {
            *count.entry((None, None)).or_default() += 1;
            let sql = format!("select a::int8, b::int8 from ({values}) v (a, b)");
            (sql, count)
        }
        _ => {
            count.retain(|(a, _), _| *a > Some(0));
            (
                format!("select a, b from ({values}) v (a, b) where a > 0"),
                count,
            )
        }
    }
}

fn run(sql: &str) -> Rows {
    let b = bind_sql(&MemCatalog::new(), &Settings::default(), sql, &[])
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let q = pscale_sql::plan::plan(&b).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let budget = MemoryBudget::new(1 << 26);
    let rows = pscale_exec::ops::run_query(&q, &budget, Env::default(), &MemSource::new())
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let int = |d: &Datum| match d {
        Datum::Null => None,
        Datum::Int4(v) => Some(*v),
        Datum::Int8(v) => i32::try_from(*v).ok(),
        d => panic!("{sql}: {d:?}"),
    };
    let mut out = Rows::new();
    for r in rows {
        *out.entry((int(&r[0]), int(&r[1]))).or_default() += 1;
    }
    out
}

#[test]
fn random_set_operations_give_the_rows_counted_by_hand() {
    let (mut kept, mut lost) = (0, 0);
    for seed in 0..TREES {
        let mut rng = Rng::new(seed);
        let (sql, want) = tree(&mut rng, 3);
        assert_eq!(run(&sql), want, "seed {seed}: {sql}");
        let sql = format!("select * from ({sql}) s (a, b) where a + 1 = 2 or b is null");
        let mut few = want.clone();
        few.retain(|(a, b), _| *a == Some(1) || b.is_none());
        assert_eq!(run(&sql), few, "seed {seed}: {sql}");
        kept += few.len();
        lost += want.len() - few.len();
    }
    assert!(kept > 500 && lost > 500, "{kept} kept, {lost} lost");
}

/// Runs `f` with the stack that a server's threads have, or more where nothing is optimised.
fn on_a_servers_stack(f: impl FnOnce() + Send + 'static) {
    let stack = match cfg!(debug_assertions) {
        true => 1 << 30,
        false => pscale_sql::STACK_BYTES,
    };
    let thread = std::thread::Builder::new().stack_size(stack);
    let done = thread.spawn(f).expect("a thread").join();
    done.expect("no panic");
}

/// As many as Postgres accepts run, and as many as it refuses are refused, within a few hundred.
#[test]
fn a_chain_of_set_operations_runs_or_is_refused_as_too_deep() {
    on_a_servers_stack(|| {
        let deep = |sql: &str| {
            let b = bind_sql(&MemCatalog::new(), &Settings::default(), sql, &[]);
            b.is_err_and(|e| e.code.as_str() == "54001")
        };
        for (op, runs, refused, want) in [
            ("except", 2_600, 2_800, 0),
            ("intersect all", 2_600, 2_800, 1),
            ("union all", 7_600, 8_300, 7_600),
            ("union", 7_600, 8_300, 1),
        ] {
            let chain = |n: usize| vec!["select 1, null::int"; n].join(&format!(" {op} "));
            let rows = run(&chain(runs));
            assert_eq!(rows.values().sum::<usize>(), want, "{op}");
            assert!(deep(&chain(refused)), "{op}");
        }
        // Unions that are not one: the outer keeps rows that the inner made one.
        let mixed = |n: usize| {
            "(".repeat(n) + "select 1, 2" + &" union select 1, 2) union all select 1, 2".repeat(n)
        };
        assert_eq!(run(&mixed(1_000)).values().sum::<usize>(), 2);
        assert!(deep(&mixed(2_100)));
        // Each level with clauses of its own.
        let nested = |n: usize| {
            "(".repeat(n) + "select 1, 2" + &" order by 1 limit 1) union all select 1, 2".repeat(n)
        };
        assert_eq!(run(&nested(1_500)).values().sum::<usize>(), 2);
        assert!(deep(&nested(1_700)));
    });
}

/// Queries of a `WITH` that each read the one before are not put into one another without end.
#[test]
fn a_long_chain_of_queries_of_a_with_is_planned() {
    on_a_servers_stack(|| {
        let chain: Vec<String> = (1..2_000)
            .map(|i| format!("w{i}(n) as (select n + 1 from w{})", i - 1))
            .collect();
        let sql = format!(
            "with w0(n) as (select 1), {} select n from w1999",
            chain.join(", ")
        );
        let bound = bind_sql(&MemCatalog::new(), &Settings::default(), &sql, &[]).expect("binds");
        plan_with(&bound, &PlanSettings::default()).expect("plans");
    });
}
