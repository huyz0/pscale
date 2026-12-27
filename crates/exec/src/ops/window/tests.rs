//! What a query's result does not show: how much is kept, what stops it, and rows given before an
//! error. The results themselves are compared with Postgres in `crates/sql/tests/windows.rs`.

use std::sync::Arc;

use crate::batch::Batch;
use crate::error::{ExecError, SqlState};
use crate::expr::{AggExpr, AggFunc, Bound, Exclude, Expr, Frame, FrameMode, WindowFunc};
use crate::interrupt::{Interrupt, Reason};
use crate::memory::MemoryBudget;
use crate::ops::{Context, Operator, build};
use crate::plan::{PhysicalPlan, SortKey, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

fn sum(column: usize) -> WindowFunc {
    WindowFunc::Agg(AggExpr::new(AggFunc::Sum, Some(Expr::Column(column))))
}

fn shift(ahead: bool, by: i32) -> WindowFunc {
    WindowFunc::Shift {
        ahead,
        value: Expr::Column(1),
        by: Some(Expr::lit(Datum::Int4(by))),
        or: None,
    }
}

fn rows_between(start: Bound, end: Bound) -> Frame {
    Frame {
        mode: FrameMode::Rows,
        start,
        end,
        exclude: Exclude::Nothing,
    }
}

fn away(n: i64) -> Expr {
    Expr::lit(Datum::Int8(n))
}

/// `(p int4, v int4)` in the order of `rows`, and `funcs` over them by partition `p` in order `v`.
struct Case {
    source: MemSource,
    plan: PhysicalPlan,
}

impl Case {
    fn new(rows: impl Iterator<Item = (i32, i32)>, frame: Frame, funcs: Vec<WindowFunc>) -> Case {
        let table = TableRef {
            id: 7,
            name: "t".into(),
            columns: vec![
                Field::new("p", SqlType::INT4, true),
                Field::new("v", SqlType::INT4, true),
            ],
            primary_key: Vec::new(),
            alias: None,
            short: None,
            scan: 0,
            heap: 0,
        };
        let mut source = MemSource::new();
        let rows = rows.map(|(p, v)| vec![Datum::Int4(p), Datum::Int4(v)]);
        source.insert(&table, &rows.collect::<Vec<_>>()).unwrap();
        let plan = PhysicalPlan::Window {
            input: Box::new(PhysicalPlan::SeqScan {
                table,
                projection: vec![0, 1],
                filter: None,
            }),
            partition: vec![0],
            order: vec![SortKey::asc(Expr::Column(1))],
            frame: Box::new(frame),
            calls: funcs.into_iter().map(|f| (f, "f".into())).collect(),
        };
        Case { source, plan }
    }

    fn context(&self) -> Context<'_> {
        Context {
            env: Env::default(),
            source: &self.source,
            interrupt: None,
        }
    }

    /// Every row until the end or an error, and the most that was held between two batches.
    fn drain(&self, op: &mut dyn Operator, budget: &MemoryBudget) -> Drained {
        let cx = self.context();
        let (mut rows, mut most) = (Vec::new(), 0);
        let mut b = Batch::empty();
        loop {
            match op.next(&cx, &mut b) {
                Ok(true) => rows.extend((0..b.rows()).map(|i| b.row(i))),
                Ok(false) => return (rows, most, None),
                Err(e) => return (rows, most, Some(e)),
            }
            most = most.max(budget.used());
        }
    }

    fn run(&self, bytes: usize) -> Drained {
        let budget = MemoryBudget::new(bytes);
        let mut op = build(&self.plan, &budget).unwrap();
        let drained = self.drain(op.as_mut(), &budget);
        drop(op);
        assert_eq!(budget.used(), 0);
        drained
    }
}

type Drained = (Vec<Vec<Datum>>, usize, Option<ExecError>);

fn number(d: &Datum) -> Option<i64> {
    match d {
        Datum::Null => None,
        Datum::Int4(v) => Some(i64::from(*v)),
        Datum::Int8(v) => Some(*v),
        other => panic!("{other:?}"),
    }
}

/// One partition of several batches, against each row's frame read anew.
#[test]
fn a_partition_longer_than_a_batch_is_one_partition() {
    let n = 7_000_i64;
    let v = |i: i64| i / 3;
    for (first, last) in [(-2, 3), (-3_000, 0), (0, 2_500), (-5, -2), (2, 4)] {
        let end = |by: i64| match by {
            0 => Bound::Current,
            1.. => Bound::Following(away(by)),
            _ => Bound::Preceding(away(-by)),
        };
        let funcs = vec![
            sum(1),
            shift(false, 2_100),
            shift(true, 1),
            WindowFunc::Rank,
            WindowFunc::First(Expr::Column(1)),
        ];
        let rows = (0..n).map(|i| (1, v(i) as i32));
        let case = Case::new(rows, rows_between(end(first), end(last)), funcs);
        let (rows, _, error) = case.run(1 << 26);
        assert_eq!((rows.len() as i64, error), (n, None));
        for (i, row) in (0..n).zip(&rows) {
            let frame = (i + first).max(0)..(i + last + 1).clamp(0, n);
            let some = !frame.is_empty();
            let at = |i: i64| (0..n).contains(&i).then(|| v(i));
            let want = [
                Some(1),
                Some(v(i)),
                some.then(|| frame.clone().map(v).sum()),
                at(i - 2_100),
                at(i + 1),
                Some(i / 3 * 3 + 1),
                some.then(|| v(frame.start)),
            ];
            let got: Vec<Option<i64>> = row.iter().map(number).collect();
            assert_eq!(got, want, "row {i} of {first}..{last}");
        }
    }
}

/// Rows that no function reads again are not kept, however long the partition.
#[test]
fn a_long_partition_is_kept_only_where_it_is_read() {
    let near = || rows_between(Bound::Preceding(away(5)), Bound::Current);
    let whole = || rows_between(Bound::First, Bound::Last);
    let funcs = || vec![WindowFunc::RowNumber, sum(1), shift(false, 3)];
    let most = |n: i32, frame: Frame| {
        let (rows, most, error) = Case::new((0..n).map(|i| (1, i)), frame, funcs()).run(1 << 26);
        assert_eq!((rows.len(), error), (n as usize, None));
        most
    };
    let (short, long) = (most(20_000, near()), most(200_000, near()));
    assert!(long <= short, "{long} bytes for more rows, {short} for few");
    assert!(most(200_000, whole()) > 4 * long);
}

#[test]
fn a_partition_that_does_not_fit_is_refused() {
    let whole = rows_between(Bound::First, Bound::Last);
    let case = Case::new((0..200_000).map(|i| (1, i)), whole, vec![sum(1)]);
    let (rows, _, error) = case.run(1 << 20);
    assert!(rows.is_empty());
    assert_eq!(error.map(|e| e.state), Some(SqlState::OutOfMemory));
}

/// A minimum over falling values keeps one of them, over rising ones all that a frame holds.
#[test]
fn values_that_may_yet_be_the_smallest_are_charged() {
    let least = |column| WindowFunc::Agg(AggExpr::new(AggFunc::Min, Some(Expr::Column(column))));
    let frame = || rows_between(Bound::Preceding(away(150_000)), Bound::Current);
    let most = |func: WindowFunc| {
        let case = Case::new((0..200_000).map(|i| (1, i)), frame(), vec![func]);
        let (rows, most, error) = case.run(1 << 26);
        assert_eq!((rows.len(), error), (200_000, None));
        (case, most)
    };
    let (_, few) = most(sum(1));
    let (case, all) = most(least(1));
    assert!(all > few + 150_000 * 4, "{all} bytes, {few} without");
    let (_, _, error) = case.run(all - 150_000 * 4);
    assert_eq!(error.map(|e| e.state), Some(SqlState::OutOfMemory));
}

/// Results that would not fit side by side are given a few at a time, also those of nulls alone.
#[test]
fn long_arrays_come_a_few_rows_at_a_time() {
    let whole = || rows_between(Bound::First, Bound::Last);
    let null = Expr::null(SqlType::INT4);
    for value in [Expr::Column(1), null] {
        let all = WindowFunc::Agg(AggExpr::new(AggFunc::ArrayAgg, Some(value.clone())));
        let case = Case::new((0..20_000).map(|i| (1, i)), whole(), vec![all]);
        let budget = MemoryBudget::new(1 << 26);
        let mut op = build(&case.plan, &budget).unwrap();
        let mut b = Batch::empty();
        let mut rows = 0;
        while op.next(&case.context(), &mut b).expect("it fits") {
            assert!(b.rows() < 2_048, "{value:?}");
            rows += b.rows();
        }
        assert_eq!(rows, 20_000);
    }
}

/// The rows before the one that fails are given first: a `LIMIT` that they satisfy never asks on.
#[test]
fn rows_before_an_error_are_given() {
    for at in [0, 1, 2_047, 2_048, 5_000] {
        // 100 / (at - v) over the row alone.
        let by = Expr::lit(Datum::Int4(at)).binary(crate::expr::BinaryOp::Sub, Expr::Column(1));
        let failing = Expr::lit(Datum::Int4(100)).binary(crate::expr::BinaryOp::Div, by);
        let alone = rows_between(Bound::Current, Bound::Current);
        let funcs = vec![WindowFunc::RowNumber, WindowFunc::First(failing)];
        let (rows, _, error) = Case::new((0..6_000).map(|i| (1, i)), alone, funcs).run(1 << 26);
        assert_eq!(rows.len(), at as usize);
        let state = error.map(|e| e.state);
        assert_eq!(state, Some(SqlState::DivisionByZero), "{at}");
    }
}

#[test]
fn it_runs_again_from_the_start() {
    let frame = rows_between(Bound::Preceding(away(2)), Bound::Current);
    let rows = (0..9_000).map(|i| (i / 4_000, i));
    let case = Case::new(rows, frame, vec![sum(1), WindowFunc::RowNumber]);
    let budget = MemoryBudget::new(1 << 26);
    let mut op = build(&case.plan, &budget).unwrap();
    let (first, ..) = case.drain(op.as_mut(), &budget);
    // And after it was left halfway.
    for halfway in [false, true] {
        assert!(op.again());
        assert_eq!(budget.used(), 0);
        if halfway {
            let mut b = Batch::empty();
            assert!(op.next(&case.context(), &mut b).unwrap());
            drop(b);
            assert!(op.again());
        }
        let (rows, _, error) = case.drain(op.as_mut(), &budget);
        assert_eq!((rows.len(), error), (9_000, None));
        assert!(rows == first);
    }
}

#[test]
fn it_stops_when_asked_to() {
    let whole = rows_between(Bound::First, Bound::Last);
    let case = Case::new((0..50_000).map(|i| (1, i)), whole, vec![sum(1)]);
    let interrupt: Arc<Interrupt> = Arc::default();
    let cx = Context {
        interrupt: Some(&interrupt),
        ..case.context()
    };
    let budget = MemoryBudget::new(1 << 26);
    let mut op = build(&case.plan, &budget).unwrap();
    let mut b = Batch::empty();
    assert!(op.next(&cx, &mut b).unwrap());
    interrupt.set(Reason::Cancel);
    let error = op.next(&cx, &mut b).unwrap_err();
    assert_eq!(error.state, SqlState::QueryCanceled);
}
