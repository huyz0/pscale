//! What a window's results do not show: which rows an aggregate over frames takes in again, which
//! it keeps, and what it reserves for them. The results themselves are compared with Postgres in
//! `crates/sql/tests/windows.rs` and the gateway's `windows.txt`.

use super::framed::{Framed, Reads, Takes};
use super::slide_tests::{LOOK, context, spans, stopped};
use crate::batch::Column;
use crate::error::{Result, SqlState};
use crate::expr::{AggExpr, AggFunc, Expr};
use crate::interrupt::Interrupt;
use crate::memory::{MemoryBudget, Reservation};
use crate::ops::window::{Hole, Span};
use crate::testgen::source::MemSource;
use crate::types::{Datum, SqlType};

/// How many rows of frames are put together.
const TOGETHER: i64 = 16_384;

/// An aggregate of the values of a column whose first row is number `base`.
struct Case {
    framed: Framed,
    /// Its arguments, all the same.
    column: Column,
    base: i64,
    work: Reservation,
}

impl Case {
    fn new(func: AggFunc, ty: SqlType, values: &[Datum], base: i64) -> Case {
        let result = match func {
            AggFunc::ArrayAgg => SqlType::of(ty.kind.array().unwrap()),
            AggFunc::Sum => SqlType::INT8,
            _ => ty,
        };
        let mut agg = AggExpr::new(func, Some(Expr::Column(0)));
        agg.second = (func == AggFunc::StringAgg).then_some(Expr::Column(0));
        let types = vec![ty; 1 + usize::from(agg.second.is_some())];
        Case {
            framed: Framed::new(&agg, types, result, false).unwrap(),
            column: Column::from_datums(ty, values).unwrap(),
            base,
            work: MemoryBudget::new(1 << 30).reservation(),
        }
    }

    fn ints(func: AggFunc, values: impl Iterator<Item = i32>, base: i64) -> Case {
        let values: Vec<Datum> = values.map(Datum::Int4).collect();
        Case::new(func, SqlType::INT4, &values, base)
    }

    fn run(
        &mut self,
        frames: &[(i64, i64)],
        holes: &[Hole],
        stop: Option<&Interrupt>,
    ) -> Result<Column> {
        let source = MemSource::new();
        let reads = Reads {
            arg: Some(&self.column),
            second: (self.framed.agg.func == AggFunc::StringAgg).then_some(&self.column),
            mask: None,
            base: self.base,
        };
        let cx = context(&source, stop);
        let (column, error) =
            self.framed
                .run(&reads, &spans(frames), holes, &cx, &mut self.work)?;
        if let Some((_, e)) = error {
            return Err(e);
        }
        assert_eq!(column.len(), frames.len());
        Ok(column)
    }
}

fn datums(c: &Column) -> Vec<Datum> {
    (0..c.len()).map(|i| c.datum(i)).collect()
}

#[test]
fn the_greatest_of_moving_frames_waits_in_a_queue() {
    for ty in [SqlType::INT4, SqlType::INT8] {
        let value = |v: i64| match ty == SqlType::INT4 {
            true => Datum::Int4(v as i32),
            false => Datum::Int8(v),
        };
        let values: Vec<Datum> = [5, 3, 4, 4, 1, 2].map(value).to_vec();
        let mut c = Case::new(AggFunc::Max, ty, &values, 100);
        let first = c.run(&[(100, 102), (100, 105)], &[], None).unwrap();
        assert_eq!(datums(&first), [5, 5].map(value));
        // Of the two fours the last.
        assert_eq!(c.framed.queue, [100, 103, 104]);
        // It goes on with the next rows, and looks at none before them.
        c.framed.queue = [100, 104].into();
        let next = c.run(&[(101, 105), (102, 106)], &[], None).unwrap();
        assert_eq!(datums(&next), [1, 2].map(value));
        assert_eq!(c.framed.queue, [105]);
        // A frame that starts where the last ended, one with fewer rows, and one before.
        let rest = [(106, 106), (103, 106), (103, 105), (100, 105)];
        let rest = c.run(&rest, &[], None).unwrap();
        let expected = [None, Some(4), Some(4), Some(5)].map(|v| v.map_or(Datum::Null, value));
        assert_eq!(datums(&rest), expected);
    }
}

#[test]
fn a_queue_is_paid_for_as_it_grows() {
    // Each less than the one before: all stay.
    for (n, bytes) in [(4, 32), (5, 64), (8, 64), (9, 128), (17, 256)] {
        let mut c = Case::ints(AggFunc::Max, (0..20).map(|i| -i), 0);
        c.run(&[(0, n)], &[], None).unwrap();
        assert_eq!(c.framed.queue.len(), n as usize);
        assert_eq!((n, c.work.bytes()), (n, bytes));
    }
}

#[test]
fn a_long_frame_of_values_that_are_kept_can_be_stopped() {
    let stop = stopped();
    // `gathered` looks once for each batch of frames, so that the rows are counted alone.
    for (func, frame, stops) in [
        (AggFunc::Max, (LOOK - 3, LOOK), false),
        (AggFunc::Max, (LOOK - 3, LOOK + 1), true),
        (AggFunc::Max, (LOOK + 1, LOOK + 5), false),
    ] {
        let mut c = Case::ints(func, 0..10, LOOK - 3);
        let result = c.run(&[frame], &[], Some(&stop));
        assert_eq!(result.is_err(), stops, "{frame:?}");
    }
    for (frame, counted) in [
        ((LOOK - 3, LOOK + 1), 3),
        ((LOOK + 1, LOOK + 5), 4),
        ((LOOK - 3, LOOK), 3),
    ] {
        let mut c = Case::ints(AggFunc::ArrayAgg, 0..10, LOOK - 3);
        let e = c.run(&[frame], &[], Some(&stop)).unwrap_err();
        assert_eq!(e.state, SqlState::QueryCanceled);
        assert_eq!(c.framed.counted.len(), counted, "{frame:?}");
    }
}

#[test]
fn rows_that_are_gathered_are_counted_once() {
    let mut c = Case::ints(AggFunc::ArrayAgg, 0..20, 50);
    c.run(&[(50, 53), (51, 55)], &[], None).unwrap();
    assert_eq!(
        (&c.framed.counted[..], c.framed.passed),
        (&[50, 51, 52, 53, 54][..], 1)
    );
    // They go on from the last, though it starts where that ended.
    c.framed.counted[4] = 53;
    c.run(&[(51, 55), (55, 56)], &[], None).unwrap();
    assert_eq!(
        (&c.framed.counted[..], c.framed.passed),
        (&[51, 52, 53, 53, 55][..], 4)
    );
    // Before that, and with fewer rows, they are counted again behind the others.
    c.run(&[(54, 56), (54, 55), (57, 58)], &[], None).unwrap();
    let (counted, passed) = (&c.framed.counted[..], c.framed.passed);
    assert_eq!((counted, passed), (&[55, 54, 55, 54, 57][..], 4));
}

#[test]
fn what_is_counted_is_paid_for_as_it_grows() {
    let bytes = |n: i64, room: usize| {
        let mut c = Case::ints(AggFunc::ArrayAgg, 0..20, 0);
        c.framed.counted.reserve(room);
        c.run(&[(0, n)], &[], None).unwrap();
        c.work.bytes()
    };
    let paid = |n| bytes(n, 0) - bytes(n, 20);
    assert_eq!([4, 5, 8, 9, 17].map(paid), [32, 64, 64, 128, 256]);
}

#[test]
fn frames_of_the_same_values_have_one_result() {
    let mut c = Case::ints(AggFunc::ArrayAgg, 0..20, 0);
    c.run(&[(0, 4)], &[], None).unwrap();
    let before = c.work.bytes();
    c.framed.ids.clear();
    let same = c.run(&[(0, 4), (0, 4), (0, 4)], &[], None).unwrap();
    assert_eq!(same.len(), 3);
    assert!(c.framed.ids.is_empty(), "nothing is gathered again");
    let (_, last) = c.framed.last.as_ref().unwrap();
    assert_eq!(c.work.bytes() - before, 3 * last.heap_bytes());
}

#[test]
fn frames_are_gathered_and_copied_together_up_to_a_number_of_rows() {
    let n = TOGETHER as i32 + 10;
    // The rows of the last ones that were taken together, and the room that was made.
    let last = |func, frames: &[(i64, i64)], holes: &[Hole]| {
        let mut c = Case::ints(func, 0..n, 7);
        c.run(frames, holes, None).unwrap();
        let rows = c.framed.ids.len() as i64;
        (
            rows,
            c.framed.gid.last().copied().unwrap(),
            c.framed.ids.capacity() as i64,
        )
    };
    let array = |frames: &[(i64, i64)]| last(AggFunc::ArrayAgg, frames, &[]);
    let three = [(7, 17), (8, 18), (9, 9 + TOGETHER - 20)];
    assert_eq!(array(&three), (TOGETHER, 2, TOGETHER));
    let rest = array(&[(7, 17), (7, 7 + TOGETHER - 9)]);
    assert_eq!(rest, (TOGETHER - 9, 0, TOGETHER - 9));
    // One alone may be longer.
    let long = (7, 7 + TOGETHER + 5);
    assert_eq!(array(&[long, (8, 10)]), (2, 0, TOGETHER + 5));
    let none = Hole {
        rows: Span { from: 0, to: 0 },
        but: -1,
    };
    let sums = |frames: &[(i64, i64)]| last(AggFunc::Sum, frames, &vec![none; frames.len()]);
    let short = (7, 7 + TOGETHER - 10);
    assert_eq!(sums(&[short, (7, 17), (7, 9)]), (2, 0, TOGETHER));
    assert_eq!(
        sums(&[short, (7, 16), (7, 9)]),
        (TOGETHER + 1, 2, TOGETHER + 1)
    );
    assert_eq!(sums(&[(7, 7 + TOGETHER), (7, 9)]), (2, 0, TOGETHER));
}

#[test]
fn the_lists_of_rows_are_paid_for_as_they_grow() {
    let mut c = Case::ints(AggFunc::Sum, 0..1, 0);
    let mut held = c.work.another();
    c.framed.room(100, &mut held).unwrap();
    assert_eq!(held.bytes(), 800);
    c.framed.room(100, &mut held).unwrap();
    c.framed.room(10, &mut held).unwrap();
    assert_eq!(held.bytes(), 800);
}

#[test]
fn strings_that_are_copied_are_paid_for() {
    let values: Vec<Datum> = (0..100)
        .map(|_| Datum::Text("x".repeat(10_000).into()))
        .collect();
    let hole = Hole {
        rows: Span { from: 1, to: 2 },
        but: -1,
    };
    let least = |limit: usize| {
        let mut c = Case::new(AggFunc::Max, SqlType::TEXT, &values, 0);
        c.work = MemoryBudget::new(limit).reservation();
        c.run(&[(0, 100)], &[hole], None).is_ok()
    };
    // The 99 strings, and what the greatest of them may take.
    assert!(!least(2_500_000));
    assert!(least(3_500_000));
}

#[test]
fn an_aggregate_says_what_it_reads_again_and_what_its_results_take() {
    let of = |func, ty: SqlType, grows| {
        let c = Case::new(func, ty, &[], 0);
        let framed = Framed::new(&c.framed.agg, vec![ty], c.framed.ty, grows).unwrap();
        (framed.rereads(), framed.takes())
    };
    let (int, text) = (SqlType::INT4, SqlType::TEXT);
    assert!(of(AggFunc::Sum, int, true) == (false, Takes::Little));
    assert!(of(AggFunc::Sum, int, false) == (true, Takes::Little));
    assert!(of(AggFunc::Max, int, true) == (false, Takes::Little));
    assert!(of(AggFunc::Max, text, true) == (false, Takes::One));
    assert!(of(AggFunc::Count, text, true) == (false, Takes::Little));
    assert!(of(AggFunc::ArrayAgg, int, true) == (true, Takes::Nulls));
    assert!(of(AggFunc::StringAgg, text, true) == (true, Takes::All));
}

#[test]
fn what_is_kept_between_batches_is_counted() {
    let mut c = Case::ints(AggFunc::ArrayAgg, 0..20, 0);
    let before = c.framed.bytes();
    c.run(&[(0, 6), (1, 9)], &[], None).unwrap();
    let f = &c.framed;
    let lists = f.ids.capacity() * 4 + f.gid.capacity() * 4 + f.counted.capacity() * 8;
    let last = f.last.as_ref().unwrap().1.heap_bytes();
    assert_eq!(f.bytes() - before, lists + last);
    let mut c = Case::ints(AggFunc::Max, 0..20, 0);
    let before = c.framed.bytes();
    c.run(&[(0, 6)], &[], None).unwrap();
    assert_eq!(c.framed.bytes() - before, 8 * c.framed.queue.capacity());
}

#[test]
fn a_frame_that_grows_needs_no_queue() {
    let mut c = Case::ints(AggFunc::Max, 0..5, 0);
    c.framed = Framed::new(&c.framed.agg, vec![SqlType::INT4], SqlType::INT4, true).unwrap();
    c.run(&[(0, 2), (0, 5)], &[], None).unwrap();
    assert_eq!(c.framed.queue.capacity(), 0);
}

#[test]
fn strings_without_a_value_are_not_counted() {
    let values = ["a", "", "b"].map(|s| match s {
        "" => Datum::Null,
        s => Datum::Text(s.into()),
    });
    let mut c = Case::new(AggFunc::StringAgg, SqlType::TEXT, &values, 0);
    c.run(&[(0, 3)], &[], None).unwrap();
    assert_eq!(c.framed.counted, [0, 2]);
}

#[test]
fn a_greatest_string_is_paid_for_before_it_is_kept_and_copied() {
    let values = [2, 9, 1, 30].map(|n| Datum::Text("x".repeat(n).into()));
    let bytes = |frames: &[(i64, i64)]| {
        let mut c = Case::new(AggFunc::Max, SqlType::TEXT, &values, 0);
        c.framed = Framed::new(&c.framed.agg, vec![SqlType::TEXT], SqlType::TEXT, true).unwrap();
        c.framed.gid = vec![0; 4];
        let column = c.run(frames, &[], None).unwrap();
        (c.work.bytes(), column.len())
    };
    // Twice the longest that comes in, the copy of the greatest and what the result takes of it.
    let none = bytes(&[(0, 0)]).0;
    assert_eq!(bytes(&[(0, 1)]).0 - none, 2 * 2 + 2 + 2);
    assert_eq!(bytes(&[(0, 3)]).0 - none, 2 * 9 + 9 + 9);
    let two = bytes(&[(0, 0), (0, 0)]).0;
    assert_eq!(
        bytes(&[(0, 3), (0, 4)]).0 - two,
        2 * 9 + 9 + 2 * 30 + 30 + 9 + 30
    );
}
