//! A state's reported bytes are what its `reserve` charged for them
//! (AC-69): exactly, for the fixed-size states, whose vectors grow only
//! by `reserve`, all at once, and are charged whole when they do, as the old ones are there
//! until the values have moved; for `min` and `max` of strings, the vectors plus every
//! group's string buffer, never more than was charged.

use super::pick::{Kept, Pick};
use super::state::State;
use crate::batch::Column;
use crate::expr::{AggFunc, Regr};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

/// Grows a state over 30 batches of rising group counts and checks its
/// bytes after each against what `reserve` charged.
fn grow(func: AggFunc, ty: SqlType, value: impl Fn(i64) -> Datum) {
    let mut s = State::new(func, Some(ty)).unwrap();
    let mut charged = 0usize;
    let mut groups = 0usize;
    for batch in 0..30i64 {
        let n = 1 + (batch * 53 % 300) as usize;
        groups += 1 + (batch * 31 % 120) as usize;
        let datums: Vec<Datum> = (0..n as i64).map(|i| value(batch * 1000 + i)).collect();
        let strings = datums
            .iter()
            .map(|d| match d {
                Datum::Text(t) => t.len(),
                Datum::Packed(_, b) => b.len(),
                _ => 0,
            })
            .sum();
        let col = Column::from_datums(ty, &datums).unwrap();
        let rows: Vec<u32> = (0..n as u32).collect();
        let gid: Vec<u32> = (0..n).map(|i| ((i * 7) % groups) as u32).collect();
        let (before, mut call) = (s.bytes(), 0);
        s.reserve(groups, strings, n, &mut |b| {
            call += b;
            Ok(())
        })
        .unwrap();
        charged += call;
        s.resize(groups);
        s.update(Some(&col), Some(&col), &rows, &gid).unwrap();
        let bytes = s.bytes();
        if let State::Pick(Pick {
            vals: Kept::Bytes(v, heap),
            set,
            ..
        }) = &s
        {
            let held: usize = v.iter().map(Vec::capacity).sum();
            assert_eq!(*heap, held, "batch {batch}: the string bytes it counts");
            assert_eq!(bytes, set.capacity() + v.capacity() * 24 + held);
            assert!(charged >= bytes, "batch {batch}: {charged} < {bytes}");
        } else if let State::Vectors(v) = &s {
            let held: usize = v.sums.iter().map(Vec::capacity).sum();
            assert_eq!(
                bytes,
                v.sums.capacity() * 24 + v.n.capacity() * 8 + held * 8
            );
            assert!(call >= bytes - before, "batch {batch}: {call}");
        } else {
            let grown = if bytes > before { bytes } else { 0 };
            assert_eq!(call, grown, "batch {batch}: {func:?} over {ty:?}");
        }
    }
}

#[test]
fn a_states_bytes_are_what_its_reserve_charged() {
    let int = |i: i64| Datum::Int8(i * 7919 % 1001 - 500);
    let float = |i: i64| Datum::Float8((i % 97) as f64 / 4.0);
    let num = |i: i64| Datum::Numeric(Numeric::from_i64(i % 89));
    grow(AggFunc::Count, SqlType::INT8, int);
    grow(AggFunc::CountStar, SqlType::INT8, int);
    grow(AggFunc::Sum, SqlType::INT8, int);
    grow(AggFunc::Avg, SqlType::INT8, int);
    grow(AggFunc::Sum, SqlType::FLOAT8, float);
    grow(AggFunc::Avg, SqlType::FLOAT8, float);
    grow(AggFunc::Sum, SqlType::NUMERIC, num);
    grow(AggFunc::Min, SqlType::INT8, int);
    grow(AggFunc::Max, SqlType::FLOAT8, float);
    grow(AggFunc::Max, SqlType::NUMERIC, num);
    grow(AggFunc::BitXor, SqlType::INT8, int);
    grow(AggFunc::VarPop, SqlType::INT8, int);
    grow(AggFunc::StddevSamp, SqlType::NUMERIC, num);
    grow(AggFunc::VarSamp, SqlType::FLOAT8, float);
    grow(AggFunc::Regr(Regr::Slope), SqlType::FLOAT8, float);
    let uuid = |i: i64| Datum::Uuid(i128::from(i).to_be_bytes());
    grow(AggFunc::AnyValue, SqlType::of(TypeKind::Uuid), uuid);
    grow(AggFunc::BoolAnd, SqlType::BOOL, |i| Datum::Bool(i % 3 == 0));
}

#[test]
fn a_string_extreme_counts_every_buffer_it_keeps() {
    // Strings that lengthen batch by batch, so `max` keeps replacing them
    // with longer ones and `min` keeps its first.
    let text = |i: i64| Datum::Text("x".repeat(1 + (i / 1000 * 13 + i % 17) as usize).into());
    grow(AggFunc::Max, SqlType::TEXT, text);
    grow(AggFunc::Min, SqlType::TEXT, text);
}

#[test]
fn sums_of_vectors_are_charged_before_they_are_kept() {
    let vector = |_| Datum::Packed(TypeKind::Vector, [0; 28].into());
    grow(AggFunc::Sum, SqlType::of(TypeKind::Vector), vector);
    grow(AggFunc::Avg, SqlType::of(TypeKind::Vector), vector);
}

/// One group's loops (`update_single`) against the grouped loop, run by a
/// state with a second, unused group: the same value, the same error at
/// the same row, and every string byte held counted, over random batches
/// with nulls, ties (zeroes of both signs, `char(n)` values equal but for
/// trailing blanks) and
/// sums that overflow.
#[test]
fn one_groups_loops_agree_with_the_grouped_loop() {
    use crate::testgen::{Rng, value};
    let cases = [
        (AggFunc::CountStar, SqlType::INT4),
        (AggFunc::Count, SqlType::TEXT),
        (AggFunc::Sum, SqlType::INT2),
        (AggFunc::Sum, SqlType::INT4),
        (AggFunc::Sum, SqlType::INT8),
        (AggFunc::Avg, SqlType::INT8),
        (AggFunc::Avg, SqlType::FLOAT8),
        (AggFunc::Sum, SqlType::FLOAT8),
        (AggFunc::Min, SqlType::INT2),
        (AggFunc::Max, SqlType::INT4),
        (AggFunc::Max, SqlType::DATE),
        (AggFunc::Min, SqlType::INT8),
        (AggFunc::Max, SqlType::INT8),
        (AggFunc::Min, SqlType::FLOAT8),
        (AggFunc::Max, SqlType::FLOAT8),
        (AggFunc::Min, SqlType::TEXT),
        (AggFunc::Max, SqlType::TEXT),
        (AggFunc::Min, SqlType::bpchar(3)),
        (AggFunc::Max, SqlType::bpchar(3)),
        (AggFunc::Max, SqlType::NUMERIC),
    ];
    for (func, ty) in cases {
        for seed in 0..40 {
            let mut rng = Rng::new(seed);
            let (mut one, mut two) = (
                State::new(func, Some(ty)).unwrap(),
                State::new(func, Some(ty)).unwrap(),
            );
            one.resize(1);
            two.resize(2);
            for batch in 0..4 {
                let n = 1 + rng.below(60) as usize;
                let datums: Vec<Datum> = (0..n)
                    .map(|_| match rng.below(8) {
                        0 if seed % 4 > 0 => Datum::Null,
                        1 if ty == SqlType::FLOAT8 => Datum::Float8(f64::MAX),
                        // Equal to each other, told apart in the output.
                        2 if ty == SqlType::FLOAT8 => Datum::Float8(0.0),
                        3 if ty == SqlType::FLOAT8 => Datum::Float8(-0.0),
                        2 if ty == SqlType::bpchar(3) => Datum::Text("a".into()),
                        3 if ty == SqlType::bpchar(3) => Datum::Text("a  ".into()),
                        _ => value(&mut rng, ty.kind),
                    })
                    .collect();
                let col = Column::from_datums(ty, &datums).unwrap();
                let rows: Vec<u32> = (0..n as u32)
                    .filter(|_| seed % 3 == 0 || !rng.chance(5))
                    .collect();
                let gid = vec![0; n];
                let (a, b) = (
                    one.update(Some(&col), None, &rows, &gid),
                    two.update(Some(&col), None, &rows, &gid),
                );
                let at = format!("{func:?} {ty:?} seed {seed} batch {batch}");
                match (a, b) {
                    (Ok(()), Ok(())) => {}
                    (Err(a), Err(b)) => {
                        assert_eq!((a.state, a.message), (b.state, b.message), "{at}");
                        break;
                    }
                    (a, b) => panic!("{at}: {a:?} against {b:?}"),
                }
                let (x, y) = (
                    one.finish(0, 1, ty).map(|c| format!("{:?}", c.datum(0))),
                    two.finish(0, 1, ty).map(|c| format!("{:?}", c.datum(0))),
                );
                assert_eq!(format!("{x:?}"), format!("{y:?}"), "{at}");
                for s in [&one, &two] {
                    if let State::Pick(p) = s
                        && let Kept::Bytes(v, heap) = &p.vals
                    {
                        let held: usize = v.iter().map(Vec::capacity).sum();
                        assert_eq!(*heap, held, "{at}: string bytes counted");
                    }
                }
            }
        }
    }
}
