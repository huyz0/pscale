//! Which rows a state takes in as a frame goes on, and which it takes back.

use std::ops::Range;

use super::Context;
use super::slide::{Bools, Counts, Grouped, Ints, Nums, Of, Slide, Slides};
use super::state::State;
use crate::batch::Column;
use crate::error::Result;
use crate::expr::AggFunc;
use crate::interrupt::{Interrupt, Reason};
use crate::memory::MemoryBudget;
use crate::ops::window::Span;
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Interval, Numeric, SqlType, TypeKind};

/// Rows added between two looks at whether the query is to stop.
pub(super) const LOOK: i64 = 1 << 18;

pub(super) fn spans(frames: &[(i64, i64)]) -> Vec<Span> {
    let spans = frames.iter().map(|&(from, to)| Span { from, to });
    spans.collect()
}

pub(super) fn context<'a>(source: &'a MemSource, interrupt: Option<&'a Interrupt>) -> Context<'a> {
    Context {
        env: Env::default(),
        source,
        interrupt,
    }
}

pub(super) fn stopped() -> Interrupt {
    let interrupt = Interrupt::default();
    interrupt.set(Reason::Cancel);
    interrupt
}

/// Notes what it is told.
#[derive(Default)]
struct Notes(Vec<(&'static str, Range<usize>)>);

impl Slide for Notes {
    fn clear(&mut self) {
        self.0.push(("clear", 0..0));
    }
    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        self.0.push(("add", rows));
        Ok(())
    }
    fn take_back(&mut self, rows: Range<usize>) -> bool {
        self.0.push(("back", rows));
        true
    }
    fn put(&mut self, _: usize) -> Result<()> {
        Ok(())
    }
}

/// What a state is told of `frames`, the first row being number 10, and whether it was stopped.
fn told(
    frames: &[(i64, i64)],
    grows: bool,
    stop: Option<&Interrupt>,
) -> (Vec<(&'static str, Range<usize>)>, bool) {
    let source = MemSource::new();
    let (mut notes, frames) = (Notes::default(), spans(frames));
    let mut at = Span { from: 10, to: 10 };
    let mut slides = Slides {
        frames: &frames,
        at: &mut at,
        base: 10,
        grows,
        cx: &context(&source, stop),
    };
    let failed = slides.run(&mut notes).is_some();
    (notes.0, failed)
}

#[test]
fn rows_are_taken_back_where_they_are_fewer_than_those_that_stay() {
    let told = |frames: &[(i64, i64)], grows| told(frames, grows, None).0;
    // Two go and two stay; then two would go for one to stay.
    let moving = [(10, 14), (12, 14), (14, 15)];
    let expected = [
        ("add", 0..4),
        ("back", 0..2),
        ("add", 4..4),
        ("clear", 0..0),
        ("add", 4..5),
    ];
    assert_eq!(told(&moving, false), expected);
    // Of frames that only grow the rows before are kept no more.
    let grown = [(10, 14), (10, 16), (12, 18)];
    let expected = [("add", 0..4), ("add", 4..6), ("clear", 0..0), ("add", 2..8)];
    assert_eq!(told(&grown, true), expected);
    // Back to rows before, and to fewer.
    let back = [(12, 20), (11, 20), (11, 19)];
    let expected = [
        ("clear", 0..0),
        ("add", 2..10),
        ("clear", 0..0),
        ("add", 1..10),
        ("clear", 0..0),
        ("add", 1..9),
    ];
    assert_eq!(told(&back, false), expected);
}

#[test]
fn many_rows_are_added_between_two_looks_at_the_interrupt() {
    let stop = stopped();
    let failed = |frames: &[(i64, i64)]| told(frames, false, Some(&stop)).1;
    assert!(!failed(&[(10, 10 + LOOK)]));
    assert!(failed(&[(10, 11 + LOOK)]));
    // All that the frames add counts, not what each has.
    assert!(!failed(&[(10, 20), (10, 10 + LOOK)]));
    assert!(failed(&[(10, 20), (10, 10 + LOOK), (10, 11 + LOOK)]));
}

#[test]
fn the_states_that_can_take_rows_back_do() {
    let mut n = 3;
    let mut counts = Counts {
        valid: None,
        n: &mut n,
        to: &mut [],
    };
    assert!(counts.take_back(0..2));
    assert_eq!(n, 1);
    let (mut sum, mut n) = (6i128, 3i64);
    let mut ints = Ints(Of {
        v: &[1i32, 2, 3],
        valid: None,
        now: (&mut sum, &mut n),
        to: (&mut [], &mut []),
    });
    assert!(ints.take_back(0..2));
    assert_eq!((sum, n), (3, 1));
    let (mut sum, mut n, mut widest) = (Numeric::from_i64(6), 3i64, 3);
    let mut nums = Nums {
        of: Of {
            v: &[1, 2, 3].map(Numeric::from_i64),
            valid: None,
            now: (&mut sum, &mut n),
            to: (&mut [], &mut []),
        },
        widest: &mut widest,
    };
    assert!(nums.take_back(0..2));
    assert_eq!((sum, n, widest), (Numeric::from_i64(3), 1, 1));
    let mut now = (3, 2);
    let mut bools = Bools {
        v: &[1, 0, 1],
        valid: None,
        now: &mut now,
        and: true,
        to: &mut [],
    };
    assert!(bools.take_back(0..2));
    assert_eq!(now, (1, 1));
}

/// What the state of `func` over all `values` is once it took the first two back, if it does.
fn taken_back(func: AggFunc, ty: SqlType, values: &[Datum]) -> Option<Datum> {
    let result = match func {
        AggFunc::VarPop => SqlType::NUMERIC,
        _ => ty,
    };
    let column = Column::from_datums(ty, values).unwrap();
    let mut state = State::new(func, Some(ty)).unwrap();
    let mut to = State::new(func, Some(ty)).unwrap();
    state.resize(1);
    to.resize(1);
    let mut work = MemoryBudget::new(1 << 20).reservation();
    let mut grouped = Grouped {
        state: &mut state,
        to: &mut to,
        arg: Some(&column),
        second: None,
        ids: &mut Vec::new(),
        gid: &mut Vec::new(),
        work: &mut work,
        n: &mut 0,
    };
    grouped.add(0..2).unwrap();
    grouped.add(2..values.len()).unwrap();
    let taken = grouped.take_back(0..2);
    grouped.put(0).unwrap();
    // Room for the groups' numbers of two rows, then of four.
    assert_eq!(work.bytes(), 16);
    taken.then(|| to.finish(0, 1, result).unwrap().datum(0))
}

#[test]
fn the_grouped_states_that_can_take_rows_back_do() {
    let money = SqlType::of(TypeKind::Money);
    let cash = [1, 2, 3].map(|n| Datum::Word(TypeKind::Money, n));
    let days = |days| {
        Datum::Interval(Interval {
            months: 0,
            days,
            micros: 0,
        })
    };
    let sum = |ty, values: &[Datum]| taken_back(AggFunc::Sum, ty, values);
    assert_eq!(sum(money, &cash), Some(cash[2].clone()));
    assert_eq!(sum(SqlType::INTERVAL, &[1, 2, 3].map(days)), Some(days(3)));
    // The greatest is not known without the others; a sum of floats would be rounded otherwise.
    assert_eq!(taken_back(AggFunc::Max, money, &cash), None);
    let reals = [1.0, 2.0, 3.0].map(Datum::Float4);
    assert_eq!(sum(SqlType::FLOAT4, &reals), None);
}

#[test]
fn a_variance_takes_rows_back_while_its_scale_stays() {
    let of = |ty, values: &[Datum]| {
        let Datum::Numeric(v) = taken_back(AggFunc::VarPop, ty, values)? else {
            return Some(false);
        };
        Some(v.mantissa == 10i128.pow(v.scale.into()))
    };
    // Whether it is 1, as of 3 and 5.
    let one = Some(true);
    assert_eq!(of(SqlType::INT2, &[7, -9, 3, 5].map(Datum::Int2)), one);
    assert_eq!(of(SqlType::INT4, &[7, -9, 3, 5].map(Datum::Int4)), one);
    let far = [i64::MIN, i64::MAX, 3, 5];
    assert_eq!(of(SqlType::INT8, &far.map(Datum::Int8)), one);
    let numeric = |values: [(i128, u16); 4]| {
        let values = values.map(|(mantissa, scale)| Datum::Numeric(Numeric { mantissa, scale }));
        of(SqlType::NUMERIC, &values)
    };
    assert_eq!(numeric([(7, 0), (-9, 0), (3, 0), (5, 0)]), one);
    // Squares of more than 128 bits.
    let long = 10i128.pow(30);
    assert_eq!(numeric([(long, 0), (-long, 0), (3, 0), (5, 0)]), one);
    // One with the greatest scale stays, or none does.
    assert_eq!(numeric([(70, 1), (9, 0), (30, 1), (5, 0)]), one);
    assert_eq!(numeric([(7, 0), (70, 1), (3, 0), (50, 1)]), one);
    assert_eq!(numeric([(70, 1), (9, 0), (3, 0), (5, 0)]), None);
    assert_eq!(numeric([(7, 0), (90, 1), (3, 0), (5, 0)]), None);
}
