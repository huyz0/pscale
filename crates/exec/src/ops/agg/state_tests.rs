//! A state's reported bytes are what its `reserve` charged for them
//! (AC-69): exactly, for the fixed-size states, whose vectors grow only
//! by `reserve`; for `min` and `max` of strings, the vectors plus every
//! group's string buffer, never more than was charged.

use super::state::{Extremes, State};
use crate::batch::Column;
use crate::expr::AggFunc;
use crate::types::{Datum, Numeric, SqlType};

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
                _ => 0,
            })
            .sum();
        let col = Column::from_datums(ty, &datums).unwrap();
        let rows: Vec<u32> = (0..n as u32).collect();
        let gid: Vec<u32> = (0..n).map(|i| ((i * 7) % groups) as u32).collect();
        s.reserve(groups, strings, n, &mut |b| {
            charged += b;
            Ok(())
        })
        .unwrap();
        s.resize(groups);
        s.update(Some(&col), &rows, &gid).unwrap();
        let bytes = s.bytes();
        if let State::MinMax {
            vals: Extremes::Bytes(v, heap),
            set,
            ..
        } = &s
        {
            let held: usize = v.iter().map(Vec::capacity).sum();
            assert_eq!(*heap, held, "batch {batch}: the string bytes it counts");
            assert_eq!(bytes, set.capacity() + v.capacity() * 24 + held);
            assert!(charged >= bytes, "batch {batch}: {charged} < {bytes}");
        } else {
            assert_eq!(bytes, charged, "batch {batch}: {func:?} over {ty:?}");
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
