//! Which plans have helpers, and which go on alone.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use common::crew::{Simulated, eager, query_answer};
use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use pscale_exec::ops::{Crew, Help, Helpers};
use pscale_exec::plan::{InitValue, JoinKind, PhysicalPlan, Query, SortKey, TableRef};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};

const ROWS: i32 = 30_000;

/// Idle cores, and how often a query asked for them; nobody comes.
#[derive(Default)]
struct Asked(AtomicUsize);

impl Crew for Asked {
    fn idle(&self) -> usize {
        3
    }

    fn call(&self, _: &Arc<dyn Help>, _: usize) {
        self.0.fetch_add(1, SeqCst);
    }

    fn dismiss(&self, _: &Arc<dyn Help>) {}
}

/// No idle core.
struct Busy;

impl Crew for Busy {
    fn idle(&self) -> usize {
        0
    }

    fn call(&self, _: &Arc<dyn Help>, _: usize) {
        panic!("nobody can come");
    }

    fn dismiss(&self, _: &Arc<dyn Help>) {}
}

/// `t(i int, g int)`, `i` counting its rows, and `u` with a few of them.
fn tables(rows_of_t: i32) -> (Arc<MemSource>, TableRef, TableRef) {
    let named = |id, name: &str| TableRef {
        alias: None,
        id,
        name: name.into(),
        columns: ["i", "g"]
            .map(|c| Field::new(c, SqlType::INT4, true))
            .into(),
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    };
    let (t, u) = (named(1, "t"), named(2, "u"));
    let rows = |n: i32, step: i32| -> Vec<Vec<Datum>> {
        let row = |i| vec![Datum::Int4(i * step), Datum::Int4(i % 10)];
        (0..n).map(row).collect()
    };
    let mut src = MemSource::new().with_parts(1_000);
    src.insert(&t, &rows(rows_of_t, 1)).unwrap();
    src.insert(&u, &rows(20, 1_400)).unwrap();
    (Arc::new(src), t, u)
}

fn scan(table: &TableRef) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::SeqScan {
        table: table.clone(),
        projection: vec![0, 1],
        filter: None,
    })
}

fn less(column: usize, than: i32) -> Expr {
    Expr::Column(column).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(than)))
}

fn plans(t: &TableRef, u: &TableRef) -> Vec<(String, PhysicalPlan)> {
    use PhysicalPlan as P;
    let filter = P::Filter {
        input: scan(t),
        predicate: less(1, 4),
    };
    let project = P::Project {
        input: Box::new(filter.clone()),
        exprs: vec![(Expr::Column(1), "g".into()), (Expr::Column(0), "i".into())],
    };
    let total = AggExpr::new(AggFunc::Sum, Some(Expr::Column(0)));
    let groups = |keys| P::HashAggregate {
        input: Box::new(project.clone()),
        group_by: keys,
        aggs: vec![(total.clone(), "s".into())],
    };
    let mut all = vec![
        ("scan".to_string(), *scan(t)),
        ("groups".into(), groups(vec![(Expr::Column(0), "g".into())])),
        ("one group".into(), groups(vec![])),
    ];
    for kind in [
        JoinKind::Inner,
        JoinKind::Left,
        JoinKind::Semi,
        JoinKind::Anti,
        JoinKind::NotIn,
    ] {
        let hash = P::HashJoin {
            left: Box::new(filter.clone()),
            right: scan(u),
            kind,
            keys: vec![(Expr::Column(0), Expr::Column(0))],
            residual: None,
        };
        let nested = P::NestedLoopJoin {
            left: Box::new(filter.clone()),
            right: scan(u),
            kind,
            predicate: Some(Expr::Column(0).binary(BinaryOp::Eq, Expr::Column(2))),
        };
        all.push((format!("{kind:?} hash join"), hash));
        // `NOT IN` is a hash join only.
        if kind != JoinKind::NotIn {
            all.push((format!("{kind:?} nested loop"), nested));
        }
    }
    all.push(("filter".into(), filter));
    all.push(("project".into(), project));
    all
}

/// The turns helpers take of `q`, whose rows are those it gives alone, in any order.
fn turns(name: &str, q: &Query, src: &Arc<MemSource>) -> usize {
    let mut alone = query_answer(q.clone(), src, None, 1 << 30);
    assert_eq!(alone.1, None, "{name}");
    alone.0.sort();
    let turns = (0..4).map(|seed| {
        let crew = Simulated::new(seed);
        let mut got = query_answer(q.clone(), src, Some(eager(Arc::clone(&crew) as _)), 1 << 30);
        got.0.sort();
        assert!(
            alone == got,
            "{name}: {} rows, not {}",
            got.0.len(),
            alone.0.len()
        );
        crew.helped.load(SeqCst)
    });
    turns.sum()
}

#[test]
fn operators_over_a_scan_have_helpers() {
    let (src, t, u) = tables(ROWS);
    for (name, root) in plans(&t, &u) {
        let q = Query { init: vec![], root };
        assert!(turns(&name, &q, &src) > 4, "{name}");
    }
}

/// Each thread would know only which right rows it found a partner for itself.
#[test]
fn a_full_join_is_one_threads() {
    let (src, t, u) = tables(ROWS);
    let join = |left, right| PhysicalPlan::HashJoin {
        left: scan(left),
        right: scan(right),
        kind: JoinKind::Full,
        keys: vec![(Expr::Column(0), Expr::Column(0))],
        residual: Some(Expr::Column(0).binary(BinaryOp::Lt, Expr::Column(2))),
    };
    for root in [join(&t, &u), join(&u, &t)] {
        let q = Query { init: vec![], root };
        turns("full join", &q, &src);
    }
}

/// An init value is computed by the query's thread, when a row first asks for it: until then
/// nobody helps, and then helpers read it.
#[test]
fn a_value_not_computed_yet_is_waited_for() {
    let (src, t, u) = tables(ROWS);
    let of = |plan| Box::new(plan);
    let three = of(PhysicalPlan::Values {
        schema: vec![Field::new("n", SqlType::INT4, false)],
        rows: vec![vec![Expr::lit(Datum::Int4(3))]],
    });
    let late = |from: i32| {
        let value = Expr::InitRef {
            index: 0,
            ty: SqlType::INT4,
        };
        let is = Expr::Column(1).binary(BinaryOp::Eq, value);
        Expr::Or(vec![less(0, from), is])
    };
    let shapes = |from| {
        let predicate = late(from);
        let filter = PhysicalPlan::Filter {
            input: scan(&t),
            predicate: predicate.clone(),
        };
        let project = PhysicalPlan::Project {
            input: scan(&t),
            exprs: vec![(predicate.clone(), "x".into())],
        };
        let scanned = PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0],
            filter: Some(predicate.clone()),
        };
        let join = PhysicalPlan::HashJoin {
            left: scan(&t),
            right: scan(&u),
            kind: JoinKind::Inner,
            keys: vec![(Expr::Column(1), Expr::Column(1))],
            residual: Some(predicate.clone()),
        };
        let count = AggExpr::new(AggFunc::Count, Some(predicate.clone()));
        let args = PhysicalPlan::HashAggregate {
            input: scan(&t),
            group_by: vec![],
            aggs: vec![(count, "n".into())],
        };
        let keys = PhysicalPlan::HashAggregate {
            input: scan(&t),
            group_by: vec![(predicate, "k".into())],
            aggs: vec![],
        };
        [filter, project, scanned, join, args, keys].map(of)
    };
    for (from, helped) in [(0, true), (ROWS, false), (ROWS - 3_000, false)] {
        for (i, root) in shapes(from).into_iter().enumerate() {
            let q = Query {
                init: vec![InitValue::Subquery(three.clone())],
                root: *root,
            };
            let n = turns(&format!("shape {i} from {from}"), &q, &src);
            assert_eq!(n > 0, helped, "shape {i} from {from}: {n}");
        }
    }
}

/// With the settings a node has.
#[test]
fn a_short_query_asks_nobody() {
    for (rows, asks) in [(1, false), (24_000, false), (100_000, true)] {
        let (src, t, _) = tables(rows);
        let sum = AggExpr::new(AggFunc::Sum, Some(Expr::Column(0)));
        let total = PhysicalPlan::HashAggregate {
            input: scan(&t),
            group_by: vec![],
            aggs: vec![(sum, "s".into())],
        };
        for root in [*scan(&t), total] {
            let q = Query { init: vec![], root };
            let crew = Arc::<Asked>::default();
            let helpers = Helpers::new(Arc::clone(&crew) as _, 3);
            let got = query_answer(q, &src, Some(helpers), 1 << 30);
            assert_eq!(got.1, None);
            assert_eq!(crew.0.load(SeqCst) > 0, asks, "{rows} rows");
        }
    }
}

/// A long sort's rows come in one thread's order, with helpers for the sort itself too, and
/// without them where memory has no room for what that takes.
#[test]
fn a_long_sort_has_helpers_of_its_own() {
    let rows = 70_000;
    let (src, t, _) = tables(rows);
    let sorted = |input| {
        let g = SortKey {
            descending: true,
            ..SortKey::asc(Expr::Column(1))
        };
        PhysicalPlan::Sort {
            input,
            keys: vec![g],
        }
    };
    // Rows that no scan gives: all help is with the sort.
    let given = |i| [i, i % 10].map(|v| Expr::lit(Datum::Int4(v))).to_vec();
    let values = Box::new(PhysicalPlan::Values {
        schema: t.columns.clone(),
        rows: (0..rows).map(given).collect(),
    });
    for (input, scanned) in [(scan(&t), true), (values, false)] {
        let q = Query {
            init: vec![],
            root: sorted(input),
        };
        let alone = query_answer(q.clone(), &src, None, 1 << 30);
        assert_eq!((alone.0.len(), &alone.1), (rows as usize, &None));
        let helped = |budget| {
            let turns = (0..6).map(|seed| {
                let crew = Simulated::new(seed);
                let helpers = Some(eager(Arc::clone(&crew) as _));
                let got = query_answer(q.clone(), &src, helpers, budget);
                assert!(got == alone, "{budget}: {:?}", got.1);
                crew.helped.load(SeqCst)
            });
            turns.sum::<usize>()
        };
        assert!(helped(1 << 30) > 0);
        if !scanned {
            assert_eq!(helped(3 << 20), 0);
            // An idle core is asked, and does no harm if it does not come.
            let crew = Arc::<Asked>::default();
            let helpers = Helpers::new(Arc::clone(&crew) as _, 3);
            assert!(query_answer(q.clone(), &src, Some(helpers), 1 << 30) == alone);
            assert!(crew.0.load(SeqCst) > 0);
            // One that keeps the first rows only is taken alone, however many these are.
            let q = Query {
                init: vec![],
                root: PhysicalPlan::Limit {
                    input: Box::new(q.root.clone()),
                    limit: Some(Expr::lit(Datum::Int8(66_000))),
                    offset: None,
                },
            };
            let crew = Simulated::new(1);
            let helpers = Some(eager(Arc::clone(&crew) as _));
            let got = query_answer(q, &src, helpers, 1 << 30);
            assert!(got.0 == alone.0[..66_000], "{:?}", got.1);
            assert_eq!(crew.helped.load(SeqCst), 0);
        }
    }
}

/// A long right side has helpers of its own, where memory has room for what that takes, and gives
/// the rows that one thread gives, in their order.
#[test]
fn a_long_build_has_helpers_of_its_own() {
    let (src, t, u) = tables(20);
    for (rows, budgets) in [
        (70_000, [(1 << 30, true), (3_800_000, false)]),
        (140_000, [(1 << 30, true); 2]),
    ] {
        // Rows that no scan gives, five of one key: all help is with the slots.
        let given = |i| [i / 5, i].map(|v| Expr::lit(Datum::Int4(v))).to_vec();
        let q = Query {
            init: vec![],
            root: PhysicalPlan::HashJoin {
                left: scan(&u),
                right: Box::new(PhysicalPlan::Values {
                    schema: t.columns.clone(),
                    rows: (0..rows).map(given).collect(),
                }),
                kind: JoinKind::Inner,
                keys: vec![(Expr::Column(0), Expr::Column(0))],
                residual: None,
            },
        };
        let alone = query_answer(q.clone(), &src, None, 1 << 30);
        assert!(alone.1.is_none() && alone.0.len() >= 50);
        // No core is idle: the same way, by one thread.
        let nobody = Helpers::new(Arc::new(Busy) as _, 3);
        assert!(query_answer(q.clone(), &src, Some(nobody), 1 << 30) == alone);
        for (budget, has) in budgets {
            let turns = (0..6).map(|seed| {
                let crew = Simulated::new(seed);
                let helpers = Some(eager(Arc::clone(&crew) as _));
                let got = query_answer(q.clone(), &src, helpers, budget);
                assert!(got == alone, "{rows} {budget}: {:?}", got.1);
                crew.helped.load(SeqCst)
            });
            assert_eq!(turns.sum::<usize>() > 0, has, "{rows} {budget}");
        }
    }
}
