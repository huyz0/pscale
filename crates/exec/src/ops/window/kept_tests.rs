//! What a window keeps, says that it needs, and pays for.

use std::sync::Arc;

use super::args::Args;
use super::calls::{Call, View};
use super::frame::{Ahead, Chunk, Framer, Hole};
use super::marks::{Marks, Span};
use super::{Context, OUT_ROWS, Operator, Window};
use crate::batch::{Batch, Column, Sel};
use crate::error::{Result, SqlState};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Bound, Exclude, Expr, Frame, FrameMode};
use crate::expr::{WindowFunc, WindowFunc::RowNumber};
use crate::memory::MemoryBudget;
use crate::plan::SortKey;
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, Schema, SqlType};

fn ints(values: impl Iterator<Item = i64>) -> Column {
    let values: Vec<Datum> = values.map(Datum::Int8).collect();
    Column::from_datums(SqlType::INT8, &values).unwrap()
}

fn texts(values: &[Option<&str>]) -> Column {
    let value = |v: &Option<&str>| v.map_or(Datum::Null, |v| Datum::Text(v.into()));
    let values: Vec<Datum> = values.iter().map(value).collect();
    Column::from_datums(SqlType::TEXT, &values).unwrap()
}

fn number(v: i64) -> Expr {
    Expr::lit(Datum::Int8(v))
}

fn frame(mode: FrameMode, start: Bound, end: Bound) -> Frame {
    Frame {
        mode,
        start,
        end,
        exclude: Exclude::Nothing,
    }
}

/// The framer of `f` over one key, its distances computed.
fn framer(f: &Frame) -> Framer {
    let mut framer = Framer::new(f, &[0], &[SortKey::asc(Expr::col(0))]);
    framer.open(&Env::default()).unwrap();
    framer
}

#[test]
fn a_function_needs_what_either_does() {
    let of = |rows, peers, part| Ahead { rows, peers, part };
    let same = |a: Ahead, b: Ahead| (a.rows, a.peers, a.part) == (b.rows, b.peers, b.part);
    let got = of(3, true, false).and(of(5, false, false));
    assert!(same(got, of(5, true, false)));
    let got = of(3, false, true).and(of(1, true, false));
    assert!(same(got, of(3, true, true)));
}

#[test]
fn what_a_frame_needs_to_have_seen() {
    let of = |mode, start, end| {
        let a = framer(&frame(mode, start, end)).ahead();
        (a.rows, a.peers, a.part)
    };
    let (rows, groups) = (FrameMode::Rows, FrameMode::Groups);
    let (after, before) = (
        |n| Bound::Following(number(n)),
        |n| Bound::Preceding(number(n)),
    );
    assert_eq!(of(rows, before(2), Bound::Current), (0, false, false));
    assert_eq!(of(rows, after(2), after(7)), (7, false, false));
    assert_eq!(of(rows, Bound::First, Bound::Last), (0, false, true));
    assert_eq!(of(groups, Bound::First, Bound::Current), (0, true, false));
    assert_eq!(of(groups, before(2), before(1)), (0, true, false));
    assert_eq!(of(groups, before(2), after(1)), (0, true, true));
    let mut ties = frame(rows, Bound::First, Bound::Current);
    ties.exclude = Exclude::Ties;
    let framer = framer(&ties);
    assert!(framer.ahead().peers && !framer.grows());
}

#[test]
fn the_rows_and_groups_that_a_later_frame_reads() {
    let last = Span { from: 5, to: 9 };
    let (before, after) = (Bound::Preceding(number(2)), Bound::Following(number(3)));
    let rows = framer(&frame(FrameMode::Rows, before.clone(), after.clone()));
    assert_eq!((rows.low(last, true), rows.low(last, false)), (5, 9));
    assert_eq!(rows.low_group((1, 7)), 7);
    // One by distance goes on from where it was, which is the partition's start still.
    let range = framer(&frame(FrameMode::Range, before.clone(), after.clone()));
    assert_eq!((range.low(last, true), range.low(last, false)), (0, 0));
    let groups = framer(&frame(FrameMode::Groups, before, after));
    assert_eq!((groups.low(last, true), groups.low(last, false)), (5, 9));
    assert_eq!(groups.low_group((1, 7)), 4);
}

#[test]
fn what_is_kept_beside_the_rows_is_counted() {
    let span = Span { from: 1, to: 2 };
    let chunk = Chunk {
        from: 0,
        places: vec![(0, 0); 3],
        frames: vec![span; 5],
        holes: vec![Hole { rows: span, but: 1 }; 7],
        of: vec![0; 11],
    };
    assert_eq!(chunk.bytes(), 3 * 16 + 5 * 16 + 7 * 24 + 11 * 4);
    let mut marks = Marks::default();
    assert_eq!(marks.bytes(), 0);
    // One partition of 64 groups: lists that double, and two marks a row.
    marks.add(&[ints(0..64)], 0, 64, (&[], &[0]));
    assert_eq!(marks.bytes(), 4 * 16 + 64 * 8 + 2 * 64);
}

#[test]
fn neighbours_that_differ_begin_groups() {
    let begins = |c: Column| {
        let mut marks = Marks::default();
        let n = c.len();
        marks.add(&[c], 0, n, (&[], &[0]));
        let groups = marks.groups_of(0);
        let first = (groups.from..groups.to).map(|g| marks.group(g).from);
        first.collect::<Vec<_>>()
    };
    let (some, none) = (Some, None::<i16>);
    // The value under a null is zero, and no value.
    let values = [some(0), none, none, some(0), some(0), some(4)];
    for ty in [SqlType::INT2, SqlType::INT4, SqlType::INT8] {
        let value = |v: &Option<i16>| match (v, ty == SqlType::INT2, ty == SqlType::INT4) {
            (None, ..) => Datum::Null,
            (Some(v), true, _) => Datum::Int2(*v),
            (Some(v), _, true) => Datum::Int4((*v).into()),
            (Some(v), ..) => Datum::Int8((*v).into()),
        };
        let datums: Vec<Datum> = values.iter().map(value).collect();
        assert_eq!(
            begins(Column::from_datums(ty, &datums).unwrap()),
            [0, 1, 3, 5]
        );
    }
}

fn input() -> Schema {
    vec![
        Field::new("n", SqlType::INT8, true),
        Field::new("s", SqlType::TEXT, true),
    ]
}

#[test]
fn arguments_are_weighed_by_their_values() {
    let mut args = Args::new(2);
    let s = args.add(Some(&Expr::col(1)), None, &input()).unwrap();
    let n = args.add(Some(&Expr::col(0)), None, &input()).unwrap();
    assert_eq!(args.add(Some(&Expr::col(1)), None, &input()).unwrap(), s);
    assert_eq!((args.place(s).0, args.place(n).0, args.width), (1, 0, 2));
    let mut values = vec![Some("abc"); 16];
    values.extend([None, Some("defghij"), None, Some("k")]);
    let columns = [ints(0..20), texts(&values)];
    args.weigh(&columns, 0);
    let size = args.size(s);
    assert_eq!((size.rows, size.valued, size.longest), (20, 18, 7));
    assert_eq!(size.held, 18 * 16 + 20 / 8 + 16 * 3 + 7 + 1);
    // The last four again, as if they had come since; then all anew.
    args.weigh(&columns, 16);
    let size = args.size(s);
    assert_eq!((size.rows, size.valued), (24, 20));
    assert_eq!(size.held, 20 * 16 + 2 + 16 * 3 + 2 * 8);
    args.weigh(&columns, 0);
    assert_eq!((args.size(s).rows, args.size(n).held), (20, 20 * 16 + 2));
}

#[test]
fn rows_whose_arguments_fail_are_remembered_until_they_are_given() {
    let mut args = Args::new(2);
    let over = number(1).binary(BinaryOp::Div, Expr::col(0));
    let a = args.add(Some(&over), None, &input()).unwrap();
    let batch = Batch::new(
        vec![ints([1, 0, 2, 0, 0].into_iter()), texts(&[None; 5])],
        5,
    );
    let compute = |args: &mut Args, first| {
        let mut give = |_: usize, _: &Column| Ok(());
        args.compute(&batch, first, 2, &Env::default(), &mut give)
    };
    assert!(args.good(a));
    assert_eq!(args.bytes(), 0);
    compute(&mut args, 10).unwrap();
    assert!(!args.good(a));
    let bad = |args: &Args, from, to| args.bad(a, from, to).map(|(row, _)| row);
    assert_eq!(bad(&args, 10, 15), Some(11));
    assert_eq!((bad(&args, 12, 13), bad(&args, 12, 14)), (None, Some(13)));
    let three = args.bytes();
    assert!(three >= 3 * 128);
    args.forget(13);
    assert_eq!(bad(&args, 0, 15), Some(13));
    assert_eq!(args.bytes(), three / 3 * 2);
}

#[test]
fn an_argument_that_does_not_fit_ends_the_query() {
    let mut args = Args::new(2);
    let twice = Expr::col(1).binary(BinaryOp::Concat, Expr::col(1));
    args.add(Some(&twice), None, &input()).unwrap();
    let long = "x".repeat(200_000);
    let batch = Batch::new(vec![ints(0..8), texts(&[Some(&*long); 8])], 8);
    let budget = MemoryBudget::new(1_000_000);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let mut give = |_: usize, _: &Column| Ok(());
    let e = args.compute(&batch, 0, 2, &env, &mut give).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
}

fn call(f: &WindowFunc, args: &mut Args) -> Call {
    Call::new(f, args, &input(), false, &Env::default()).unwrap()
}

fn shift(ahead: bool, by: i32) -> WindowFunc {
    WindowFunc::Shift {
        ahead,
        value: Expr::col(1),
        by: Some(Expr::lit(Datum::Int4(by))),
        or: None,
    }
}

#[test]
fn what_functions_read_before_and_after_a_row() {
    let mut args = Args::new(2);
    let mut of = |f: &WindowFunc| {
        let c = call(f, &mut args);
        (c.ahead().rows, c.low(100, 40))
    };
    assert_eq!(of(&shift(true, 3)), (3, 100));
    assert_eq!(of(&shift(true, -3)), (0, 97));
    assert_eq!(of(&shift(false, 3)), (0, 97));
    assert_eq!(of(&shift(false, -3)), (3, 100));
    assert_eq!(of(&RowNumber), (0, i64::MAX));
    let first = WindowFunc::First(Expr::col(1));
    let count = WindowFunc::Agg(AggExpr::new(AggFunc::CountStar, None));
    let mut of = |f: &WindowFunc| {
        let c = call(f, &mut args);
        (c.framed(), c.rereads())
    };
    assert_eq!(of(&RowNumber), (false, false));
    assert_eq!(of(&shift(true, 1)), (false, false));
    assert_eq!(of(&first), (true, true));
    assert_eq!(of(&count), (true, true));
}

#[test]
fn long_results_are_given_a_few_at_a_time() {
    let mut args = Args::new(2);
    let calls = [
        shift(true, 1),
        WindowFunc::First(Expr::col(1)),
        WindowFunc::Agg(AggExpr::new(AggFunc::Max, Some(Expr::col(1)))),
        WindowFunc::Agg(AggExpr::new(AggFunc::Count, Some(Expr::col(1)))),
        RowNumber,
    ];
    let calls = calls.map(|f| call(&f, &mut args));
    let widest = |args: &Args| calls.iter().map(|c| c.widest(args)).collect::<Vec<_>>();
    let long = "x".repeat(40_000);
    args.weigh(&[ints(0..1), texts(&[Some(&long)])], 0);
    assert_eq!(widest(&args), [0; 5]);
    args.weigh(&[ints(0..2), texts(&[Some(&*long); 2])], 0);
    assert_eq!(widest(&args), [40_000, 40_000, 40_000, 0, 0]);
}

/// Gives the rows of `column` a batch of each size at a time.
struct Sizes {
    schema: Arc<Schema>,
    sizes: std::vec::IntoIter<usize>,
    next: i64,
}

impl Operator for Sizes {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }
    fn next(&mut self, _: &Context<'_>, out: &mut Batch) -> Result<bool> {
        let Some(n) = self.sizes.next() else {
            return Ok(false);
        };
        let to = self.next + n as i64;
        *out = Batch::new(vec![ints(self.next..to)], n);
        self.next = to;
        Ok(true)
    }
    fn rest(&mut self) {}
}

/// `row_number()` over batches of `sizes` rows.
fn numbered(sizes: Vec<usize>, budget: &MemoryBudget) -> Window {
    let field = |name| Field::new(name, SqlType::INT8, true);
    let input = Sizes {
        schema: Arc::new(vec![field("x")]),
        sizes: sizes.into_iter(),
        next: 0,
    };
    let current = frame(FrameMode::Range, Bound::First, Bound::Current);
    let schema = vec![field("x"), field("n")];
    Window::new(
        Box::new(input),
        &[],
        &[],
        &current,
        vec![RowNumber],
        schema,
        budget,
    )
}

#[test]
fn rows_that_were_given_are_dropped_once_they_are_most() {
    let source = MemSource::new();
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    // After each batch the number of the first row that is kept.
    let kept = |sizes: Vec<usize>| {
        let budget = MemoryBudget::new(1 << 24);
        let mut w = numbered(sizes, &budget);
        let (mut out, mut bases) = (Batch::empty(), Vec::new());
        while w.next(&cx, &mut out).unwrap() {
            bases.push(w.base);
            let rows: usize = w.rows.iter().map(Column::heap_bytes).sum();
            let own = w.marks.bytes() + w.chunk.bytes();
            assert_eq!(w.held.bytes(), rows + own);
            assert_eq!(budget.used(), rows + own);
        }
        bases
    };
    let n = OUT_ROWS;
    let all = n as i64;
    // The last row stays, as the next is compared with it.
    assert_eq!(kept(vec![n]), [0]);
    assert_eq!(kept(vec![n + 1]), [all, all]);
    assert_eq!(kept(vec![2 * n]), [all, all]);
    assert_eq!(kept(vec![2 * n + 1]), [0, 2 * all, 2 * all]);
}

#[test]
fn the_buffers_of_a_batch_are_used_again() {
    let source = MemSource::new();
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let budget = MemoryBudget::new(1 << 24);
    let mut w = numbered(vec![OUT_ROWS; 3], &budget);
    let mut out = Batch::empty();
    assert!(w.next(&cx, &mut out).unwrap());
    let place = |c: &Column| match &c.values {
        crate::batch::Values::I64(v) => (v.as_ptr(), v.capacity()),
        _ => panic!("not of numbers"),
    };
    let first = place(&out.columns[0]);
    assert!(w.next(&cx, &mut out).unwrap());
    assert_eq!(place(&out.columns[0]), first);
    // One of another layout, or that is paid for by the reader, is not.
    out.columns[0] = texts(&[Some("a")]);
    assert!(w.next(&cx, &mut out).unwrap());
    assert_eq!(out.columns[0].datum(0), Datum::Int8(2 * OUT_ROWS as i64));
}

#[test]
fn a_distance_of_each_row_is_read_from_its_own() {
    let mut args = Args::new(2);
    let by = Expr::col(0).cast(SqlType::INT4);
    let f = WindowFunc::Shift {
        ahead: false,
        value: Expr::col(1),
        by: Some(by),
        or: None,
    };
    let mut c = call(&f, &mut args);
    let mut columns = vec![ints([0, 1, 1, 3].into_iter())];
    columns.push(texts(&[Some("a"), Some("b"), Some("c"), Some("d")]));
    let batch = Batch::new(columns.clone(), 4);
    let mut give = |_: usize, c: &Column| {
        columns.push(Column::with_capacity(c.ty, 0)?);
        columns[2].extend_from(c, Sel::All(4))
    };
    args.compute(&batch, 20, 2, &Env::default(), &mut give)
        .unwrap();
    let mut marks = Marks::default();
    // The rows before 20 are not kept any more.
    let more = [ints(std::iter::repeat_n(7, 24))];
    marks.add(&more, 0, 24, (&[0], &[]));
    let mut chunk = Chunk::default();
    chunk.place(&marks, (0, 0), 21, 24);
    let view = View {
        columns: &columns,
        base: 20,
        args: &args,
        marks: &marks,
    };
    let source = MemSource::new();
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let mut work = MemoryBudget::new(1 << 20).reservation();
    let (got, error) = c.run(&chunk, &view, &cx, &mut work).unwrap();
    assert!(error.is_none());
    let got: Vec<Datum> = (0..3).map(|i| got.datum(i)).collect();
    assert_eq!(got, ["a", "b", "a"].map(|s| Datum::Text(s.into())));
}
