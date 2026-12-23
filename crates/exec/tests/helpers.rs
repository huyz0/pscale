//! A query that others help with answers as one thread does: the same rows
//! in the same order, then the same error. Helpers are simulated on the
//! query's thread, coming and leaving after any batch by a seed, and then
//! real threads.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use common::crew::{Answer, Simulated, answer, eager};
use common::plans::prepare;
use common::random_plans::{random_plan, table};
use pscale_exec::batch::Batch;
use pscale_exec::error::Result;
use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr};
use pscale_exec::func::Func;
use pscale_exec::interrupt::{Interrupt, Reason};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Helpers, KeyEnd, Pool, Ready, RowCursor, Run, Settings, TableSource};
use pscale_exec::plan::{IndexRef, JoinKind, PhysicalPlan, Query, TableRef};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::testgen::suite;
use pscale_exec::types::{Datum, Field, Numeric, SqlType, TypeKind};

fn aggregates(p: &PhysicalPlan) -> bool {
    matches!(p, PhysicalPlan::HashAggregate { .. }) || p.children().into_iter().any(aggregates)
}

/// A left join gives the rows without a match after the others of their
/// batch, and parts have other batches.
fn left_join(p: &PhysicalPlan) -> bool {
    use PhysicalPlan as P;
    matches!(
        p,
        P::HashJoin {
            kind: JoinKind::Left,
            ..
        } | P::NestedLoopJoin {
            kind: JoinKind::Left,
            ..
        }
    ) || p.children().into_iter().any(left_join)
}

/// `t` with many batches of a few random rows, `u` small, and plans.
fn case(seed: u64) -> (Arc<MemSource>, Vec<PhysicalPlan>) {
    let mut rng = Rng::new(seed);
    let n = 1 + rng.below(60) as usize;
    let (t, few) = table(&mut rng, 1, "t", n);
    let n = rng.below(20) as usize;
    let (u, small) = table(&mut rng, 2, "u", n);
    let rows = (0..4_000 + rng.below(12_000) as usize).map(|i| {
        let mut r = rng.pick(&few);
        r[0] = Datum::Int4(i as i32);
        r
    });
    let rows: Vec<_> = rows.collect();
    let part = 1 + rng.below(3_000) as usize;
    let mut src = MemSource::new().with_parts(part);
    src.insert(&t, &rows).unwrap();
    src.insert(&u, &small).unwrap();
    let plans = (0..4).map(|_| random_plan(&mut rng, &t, &u).0);
    let plans = plans.filter_map(|p| prepare(&p).ok()).collect();
    (Arc::new(src), plans)
}

fn compare(name: &str, plan: &PhysicalPlan, alone: &Answer, helped: &Answer) {
    // An aggregate computes its arguments a batch at a time, and parts have
    // other batches: which of two errors comes first may differ.
    let both = alone.1.is_some() && helped.1.is_some();
    if both && aggregates(plan) {
        return;
    }
    // The order of a sum may decide whether it passes 38 digits.
    let overflow = |a: &Answer| {
        let e = a.1.as_ref();
        e.is_some_and(|(_, m)| m == "value overflows numeric format")
    };
    if aggregates(plan) && (overflow(alone) || overflow(helped)) {
        return;
    }
    assert_eq!(alone.1, helped.1, "{name}: {plan:?}");
    if left_join(plan) {
        // Which row of a group is first, and in which order floats are
        // added, follow from the order of the rows.
        assert_eq!(alone.0.len(), helped.0.len(), "{name}: {plan:?}");
        let sorted = |a: &Answer| a.0.iter().cloned().collect::<BTreeSet<_>>();
        assert!(
            aggregates(plan) || sorted(alone) == sorted(helped),
            "{name}: {plan:?}"
        );
        return;
    }
    let differs = alone.0.iter().zip(&helped.0).position(|(a, b)| a != b);
    let at = differs.unwrap_or(alone.0.len().min(helped.0.len()));
    assert!(
        alone.0 == helped.0,
        "{name}: {} rows and {}, row {at} is {:?} and {:?} of {plan:?}",
        alone.0.len(),
        helped.0.len(),
        alone.0.get(at),
        helped.0.get(at),
    );
}

#[test]
fn simulated_helpers_change_no_answer() {
    let seeds = std::env::var("PSCALE_FUZZ_SEEDS").map_or(60, |s| s.parse().unwrap());
    let (mut whole, mut helped) = (0, 0);
    for seed in 0..seeds {
        let (src, plans) = case(seed);
        for (i, plan) in plans.iter().enumerate() {
            let alone = answer(plan, &src, None, 1 << 30);
            let crew = Simulated::new(seed * 4 + i as u64);
            let got = answer(plan, &src, Some(eager(Arc::clone(&crew) as _)), 1 << 30);
            compare(&format!("seed {seed} plan {i}"), plan, &alone, &got);
            whole += usize::from(alone.1.is_none());
            helped += usize::from(crew.helped.load(SeqCst) > 0);
            assert!(!crew.is_asked(), "its end calls everyone off");
        }
    }
    // Most plans are helped, and many do not end in an error.
    let all = seeds as usize * 4;
    assert!(
        helped > all / 3 && whole > all / 3,
        "{helped} helped, {whole} without error"
    );
}

/// Lets the threads go, also when a check failed.
struct Close<'a>(&'a Pool);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn on_threads(threads: usize, f: impl FnOnce(&Arc<Pool>)) {
    let pool = Arc::new(Pool::new(threads + 1, |wait| wait()));
    pool.enter();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| pool.run());
        }
        let _close = Close(&pool);
        f(&pool);
    });
}

fn suite_plans(t: &TableRef) -> BTreeMap<&'static str, PhysicalPlan> {
    suite::queries(t).into_iter().collect()
}

#[test]
fn threads_change_no_answer() {
    let t = suite::table();
    let src = Arc::new(suite::source(&t, 60_000).with_parts(3_000));
    on_threads(3, |pool| {
        for (name, plan) in suite_plans(&t) {
            let alone = answer(&plan, &src, None, 1 << 30);
            for start in [1, 3, 8] {
                let helpers = Helpers {
                    start,
                    calm: 1,
                    ..Helpers::new(Arc::clone(pool) as _, 3)
                };
                let got = answer(&plan, &src, Some(helpers), 1 << 30);
                compare(name, &plan, &alone, &got);
            }
        }
        for seed in 1_000..1_020 {
            let (src, plans) = case(seed);
            for plan in &plans {
                let alone = answer(plan, &src, None, 1 << 30);
                let got = answer(plan, &src, Some(eager(Arc::clone(pool) as _)), 1 << 30);
                compare(&format!("seed {seed}"), plan, &alone, &got);
            }
        }
    });
}

/// Every aggregate that parts are added up for, over few groups and many, with groups that
/// have only nulls.
#[test]
fn every_aggregate_that_adds_up_does() {
    let int = SqlType::INT4;
    let col = |name, ty| Field::new(name, ty, true);
    let t = TableRef {
        id: 1,
        name: "t".into(),
        columns: vec![
            col("i", int),
            col("b", SqlType::BOOL),
            col("d", SqlType::DATE),
            col("s", SqlType::TEXT),
            col("g", int),
            col("n", SqlType::NUMERIC),
        ],
        primary_key: vec![],
    };
    use AggFunc as F;
    let of = |f, c| (AggExpr::new(f, Some(Expr::Column(c))), "a".into());
    let mut aggs = vec![of(F::BoolAnd, 1), of(F::BoolOr, 1)];
    aggs.extend([F::Min, F::Max, F::Count].map(|f| of(f, 2)));
    aggs.extend([F::Min, F::Max].map(|f| of(f, 3)));
    let ints = [
        F::Sum,
        F::Avg,
        F::BitAnd,
        F::BitOr,
        F::BitXor,
        F::Min,
        F::Max,
    ];
    aggs.extend(ints.map(|f| of(f, 0)));
    aggs.extend([F::Sum, F::Avg].map(|f| of(f, 5)));
    // A regular expression, which each thread reads for itself.
    let sevens = Expr::Func {
        func: Func::named("textregexeq", &[TypeKind::Text; 2]).unwrap(),
        args: vec![Expr::Column(3), Expr::lit(Datum::Text("7.*[0-4]$".into()))],
    };
    aggs.push((AggExpr::new(F::BoolOr, Some(sevens)), "a".into()));
    for groups in [1, 7, 9_000] {
        let mut rng = Rng::new(groups);
        let rows = (0..20_000).map(|_| {
            let g = rng.below(groups) as i32;
            // Values of a group differ, and half of them agree in some bits.
            let i = 0x500 | rng.below(1 << (4 + g % 13)) as i32;
            let mut maybe = |d: Datum| {
                if g % 5 == 3 || rng.chance(3) {
                    Datum::Null
                } else {
                    d
                }
            };
            let row = [
                Datum::Int4(i),
                Datum::Bool((i % 9 > 0) != (g % 2 == 0)),
                Datum::Date(i),
                Datum::Text(format!("{i}").into()),
            ];
            let mut row: Vec<Datum> = row.into_iter().map(&mut maybe).collect();
            let n = maybe(Datum::Numeric(Numeric::from_i64(i64::from(i) - 9_000)));
            row.extend([Datum::Int4(g), n]);
            row
        });
        let rows: Vec<_> = rows.collect();
        let mut src = MemSource::new().with_parts(1_500);
        src.insert(&t, &rows).unwrap();
        let src = Arc::new(src);
        let plan = PhysicalPlan::HashAggregate {
            input: Box::new(PhysicalPlan::SeqScan {
                table: t.clone(),
                projection: vec![0, 1, 2, 3, 4, 5],
                filter: None,
            }),
            group_by: if groups == 1 {
                vec![]
            } else {
                vec![(Expr::Column(4), "g".into())]
            },
            aggs: aggs.clone(),
        };
        let alone = answer(&plan, &src, None, 1 << 30);
        assert_eq!(alone.1, None);
        for seed in 0..5 {
            let crew = Simulated::new(seed);
            let got = answer(&plan, &src, Some(eager(Arc::clone(&crew) as _)), 1 << 30);
            assert!(crew.beside.load(SeqCst) > 0);
            compare("aggregates", &plan, &alone, &got);
        }
    }
}

/// With any budget there is the answer or `53200`, and what one thread has room for others do
/// not take away.
#[test]
fn helpers_live_within_the_budget() {
    let t = suite::table();
    let src = Arc::new(suite::source(&t, 40_000).with_parts(2_000));
    let wanted = ["group_by_1k", "scan_filter_project"];
    let plans = suite_plans(&t);
    let many = PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection: vec![0, 1],
            filter: None,
        }),
        group_by: vec![(Expr::Column(0), "id".into())],
        aggs: vec![(
            AggExpr::new(AggFunc::Sum, Some(Expr::Column(1))),
            "s".into(),
        )],
    };
    let some = plans
        .iter()
        .filter(|(n, _)| wanted.contains(n))
        .map(|(_, p)| p);
    let mut tight = 0;
    // Each worker comes to hold every group, so the sums of all may take five times one's.
    let mut each = many.clone();
    if let PhysicalPlan::HashAggregate { group_by, .. } = &mut each {
        let k = Expr::lit(Datum::Int8(6_000));
        group_by[0].0 = Expr::Column(0).binary(BinaryOp::Mod, k);
    }
    for plan in some.chain([&many, &each]) {
        let whole = answer(plan, &src, None, 1 << 30);
        for shift in 14..26 {
            let budget = 1 << shift;
            for seed in 0..3 {
                let crew = Simulated::new(seed);
                let got = answer(plan, &src, Some(eager(crew as _)), budget);
                match &got.1 {
                    None => assert!(got.0 == whole.0),
                    Some((code, _)) => {
                        assert_eq!(code, "53200");
                        // Twice as much is enough where one thread has enough.
                        assert!(answer(plan, &src, None, budget / 2).1.is_some(), "{budget}");
                        tight += 1;
                    }
                }
            }
        }
    }
    assert!(tight > 0);
}

/// The rows of another source, whose scans panic at one of them.
struct Broken(MemSource, Arc<AtomicBool>);

struct Breaks(Box<dyn RowCursor + Send>, usize, Arc<AtomicBool>);

impl RowCursor for Breaks {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        self.1 -= 1;
        if self.1 == 0 {
            self.2.store(true, SeqCst);
            panic!("a row that breaks its reader");
        }
        self.0.next_row()
    }

    fn split(&mut self) -> Result<Vec<Box<dyn RowCursor + Send>>> {
        let broken = |(i, c)| -> Box<dyn RowCursor + Send> {
            let at = if i == 5 { 700 } else { usize::MAX };
            Box::new(Breaks(c, at, Arc::clone(&self.2)))
        };
        Ok(self
            .0
            .split()?
            .into_iter()
            .enumerate()
            .map(broken)
            .collect())
    }
}

impl TableSource for Broken {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        let c = self.0.scan(table)?;
        Ok(Box::new(Breaks(c, usize::MAX, Arc::clone(&self.1))))
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.0.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.0.range(table, index, lo, hi)
    }
}

/// A helper that panics takes its query with it, and nobody else: not the thread, nor a query
/// after it.
#[test]
fn a_panic_of_a_helper_is_an_error_of_its_query() {
    let t = suite::table();
    let plans = suite_plans(&t);
    let good = Arc::new(suite::source(&t, 60_000).with_parts(3_000));
    on_threads(3, |pool| {
        for name in ["scan_filter_project", "group_by_1k"] {
            let Some(plan) = plans.get(name) else {
                panic!("no {name} in {:?}", plans.keys());
            };
            let mut told = 0;
            for _ in 0..10 {
                let broke = Arc::<AtomicBool>::default();
                let src = suite::source(&t, 60_000).with_parts(3_000);
                let src = Arc::new(Broken(src, Arc::clone(&broke)));
                // The query's own thread may be the one that meets it.
                let got = std::panic::catch_unwind(|| {
                    answer(plan, &src, Some(eager(Arc::clone(pool) as _)), 1 << 30)
                });
                assert!(broke.load(SeqCst));
                if let Ok((_, e)) = got {
                    let (code, message) = e.expect("an error");
                    assert_eq!(
                        (&*code, &*message),
                        ("XX000", "a thread of the query panicked")
                    );
                    told += 1;
                }
            }
            assert!(told > 0, "{name}");
            let alone = answer(plan, &good, None, 1 << 30);
            let got = answer(plan, &good, Some(eager(Arc::clone(pool) as _)), 1 << 30);
            compare(name, plan, &alone, &got);
        }
    });
}

/// A panic on the query's own thread calls its helpers off as it goes.
#[test]
fn a_panic_of_the_query_leaves_nobody_at_work() {
    let t = suite::table();
    let plans = suite_plans(&t);
    for name in ["scan_filter_project", "group_by_1k"] {
        for seed in 0..5 {
            let src = suite::source(&t, 60_000).with_parts(3_000);
            let src = Arc::new(Broken(src, Arc::default()));
            let crew = Simulated::new(seed);
            // The helpers run on this thread too.
            let got = std::panic::catch_unwind(|| {
                answer(
                    &plans[name],
                    &src,
                    Some(eager(Arc::clone(&crew) as _)),
                    1 << 30,
                )
            });
            assert!(got.is_err() && !crew.is_asked(), "{name}");
        }
    }
}

/// A query that is dropped with helpers at work, or interrupted, leaves nothing behind.
#[test]
fn a_query_given_up_halfway_gives_everything_back() {
    let t = suite::table();
    let src = Arc::new(suite::source(&t, 60_000).with_parts(3_000));
    let less = Expr::Column(1).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(500)));
    let scan = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: vec![0, 4],
        filter: Some(less),
    };
    on_threads(3, |pool| {
        for batches in 0..12 {
            for interrupted in [false, true] {
                let budget = MemoryBudget::new(1 << 30);
                let interrupt = Arc::new(Interrupt::new());
                let settings = Settings {
                    params: [].into(),
                    style: Default::default(),
                    now: None,
                    session: None,
                    budget: budget.clone(),
                    interrupt: Some(Arc::clone(&interrupt)),
                    helpers: Some(eager(Arc::clone(pool) as _)),
                };
                let query = Query {
                    init: vec![],
                    root: scan.clone(),
                };
                let ready = Arc::new(Ready::new(query));
                let mut run = Run::new(ready, settings, Arc::clone(&src) as _).unwrap();
                let mut b = Batch::empty();
                for _ in 0..batches {
                    assert!(run.next(&mut b).unwrap());
                }
                if interrupted {
                    interrupt.set(Reason::Cancel);
                    let e = loop {
                        // Batches made before are still handed out, or not.
                        match run.next(&mut b) {
                            Ok(more) => assert!(more),
                            Err(e) => break e,
                        }
                    };
                    assert_eq!(e.state.code(), "57014");
                }
                drop((run, b));
                assert_eq!(budget.used(), 0);
                assert_eq!(Arc::strong_count(&interrupt), 1, "nobody works on it");
            }
        }
    });
}
