//! Batches, columns and bitmaps: what goes in comes out, nulls included.

use crate::batch::{Batch, Bitmap, Charge, Column, Sel, Values};
use crate::error::SqlState;
use crate::scalar::cast::parse;
use crate::scalar::eval::Env;
use crate::testgen::{Rng, random_batch};
use crate::types::{Datum, Numeric, SqlType};

#[test]
fn bitmaps_set_count_and_combine() {
    let mut a = Bitmap::all_set(70);
    assert_eq!(
        (a.len(), a.is_empty(), a.count_ones(), a.all()),
        (70, false, 70, true)
    );
    assert_eq!(a.words()[1], (1 << 6) - 1, "high bits past len are clear");
    a.set(3, false);
    a.set(69, false);
    assert_eq!(
        (a.count_ones(), a.all(), a.get(3), a.get(4)),
        (68, false, false, true)
    );
    let mut b = Bitmap::all_clear(70);
    assert_eq!(b.count_ones(), 0);
    b.set(4, true);
    a.and_with(&b);
    assert_eq!(a.count_ones(), 1);
    let mut c = Bitmap::all_clear(0);
    assert!(c.is_empty());
    for i in 0..130 {
        c.push(i % 3 == 0);
    }
    assert_eq!((c.len(), c.count_ones()), (130, 44));
    c.clear();
    assert!(c.is_empty());
}

/// Every executed type round-trips through a column, with nulls, and
/// gathers by a selection.
#[test]
fn columns_round_trip_and_gather() {
    let cases: Vec<(SqlType, Vec<Datum>)> = vec![
        (
            SqlType::BOOL,
            vec![Datum::Bool(true), Datum::Null, Datum::Bool(false)],
        ),
        (
            SqlType::INT2,
            vec![Datum::Int2(-1), Datum::Null, Datum::Int2(7)],
        ),
        (
            SqlType::INT4,
            vec![Datum::Int4(1), Datum::Int4(2), Datum::Null],
        ),
        (
            SqlType::INT8,
            vec![Datum::Null, Datum::Int8(i64::MIN), Datum::Int8(3)],
        ),
        (
            SqlType::FLOAT8,
            vec![Datum::Float8(-0.5), Datum::Null, Datum::Float8(2.0)],
        ),
        (
            SqlType::NUMERIC,
            vec![
                Datum::Numeric(Numeric::from_i64(5)),
                Datum::Null,
                Datum::Numeric(Numeric::NAN),
            ],
        ),
        (
            SqlType::TEXT,
            vec![
                Datum::Text("ab".into()),
                Datum::Null,
                Datum::Text("".into()),
            ],
        ),
        (
            SqlType::DATE,
            vec![Datum::Date(-3), Datum::Date(9), Datum::Null],
        ),
        (
            SqlType::TIMESTAMP,
            vec![Datum::Timestamp(1), Datum::Null, Datum::Timestamp(-2)],
        ),
    ];
    for (ty, ds) in cases {
        let c = Column::from_datums(ty, &ds).unwrap();
        assert_eq!((c.len(), c.is_empty()), (3, false));
        for (i, d) in ds.iter().enumerate() {
            assert_eq!(c.datum(i), *d, "{ty} row {i}");
            assert_eq!(c.is_valid(i), !d.is_null());
        }
        let g = c.gather(&[2, 0]);
        assert_eq!(
            (g.datum(0), g.datum(1)),
            (ds[2].clone(), ds[0].clone()),
            "{ty}"
        );
        let mut v = c.values.clone();
        v.clear();
        assert!(v.is_empty(), "{ty}");
        let empty = Column::with_capacity(ty, 4).unwrap();
        assert!(empty.is_empty());
    }
}

#[test]
fn a_value_of_another_type_is_refused() {
    let mut c = Column::with_capacity(SqlType::INT4, 1).unwrap();
    assert_eq!(
        c.push(&Datum::Text("x".into())).unwrap_err().state,
        SqlState::DatatypeMismatch
    );
    assert!(matches!(c.values, Values::I32(_)));
}

#[test]
fn batches_select_compact_and_read_rows() {
    let a = Column::from_datums(
        SqlType::INT4,
        &[Datum::Int4(1), Datum::Null, Datum::Int4(3)],
    )
    .unwrap();
    let b = Column::from_datums(
        SqlType::TEXT,
        &[
            Datum::Text("x".into()),
            Datum::Text("y".into()),
            Datum::Null,
        ],
    )
    .unwrap();
    let mut batch = Batch::new(vec![a, b], 3);
    assert_eq!(batch.rows(), 3);
    assert!(matches!(batch.live(), Sel::All(3)));
    assert_eq!(batch.compact(), batch);
    batch.sel = Some(vec![1, 2]);
    assert_eq!(batch.rows(), 2);
    assert_eq!(batch.row(0), vec![Datum::Null, Datum::Text("y".into())]);
    let c = batch.compact();
    assert_eq!((c.len, c.sel.clone()), (2, None));
    assert_eq!(c.row(1), vec![Datum::Int4(3), Datum::Null]);
    let sel = batch.live();
    assert_eq!((sel.len(), sel.is_empty()), (2, false));
    let mut seen = Vec::new();
    sel.for_each(|i| seen.push(i));
    assert_eq!(seen, vec![1, 2]);
    assert!(sel.any(|i| i == 2));
    assert!(!Sel::All(0).any(|_| true));
    assert!(Sel::Some(&[]).is_empty());
}

#[test]
fn extending_a_bitmap_sets_the_new_bits_a_word_at_a_time() {
    for from in [0usize, 1, 63, 64, 65, 100, 128] {
        for to in [0usize, 1, 2, 63, 64, 65, 127, 128, 129, 200] {
            let mut model = Bitmap::all_clear(from);
            let mut b = Bitmap::all_clear(from);
            while model.len() < to {
                model.push(true);
            }
            b.extend_set(to);
            assert_eq!(b, model, "from {from} to {to}");
            assert_eq!(
                b.count_ones(),
                to.saturating_sub(from),
                "from {from} to {to}"
            );
        }
    }
}

#[test]
fn a_charge_lends_its_reservation_unless_a_copy_holds_it() {
    let budget = crate::memory::MemoryBudget::new(1000);
    let of = |n| {
        let mut held = budget.reservation();
        held.resize(n).unwrap();
        held
    };
    let mut charge = Charge::new(of(300));
    let mut held = charge.take().unwrap();
    held.resize(400).unwrap();
    charge.give(held);
    assert_eq!(budget.used(), 400);
    // The copy keeps what they held together.
    let copy = charge.clone();
    assert!(charge.take().is_none());
    charge.give(of(500));
    assert_eq!(budget.used(), 900);
    drop(copy);
    assert_eq!(budget.used(), 500);
    drop(charge);
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_column_cut_short_has_its_first_rows() {
    for ty in [
        SqlType::INT4,
        SqlType::TEXT,
        SqlType::BOOL,
        SqlType::NUMERIC,
    ] {
        let values = [Some("1"), None, Some("0"), None];
        let mut cut = Column::with_capacity(ty, 4).unwrap();
        let mut short = Column::with_capacity(ty, 4).unwrap();
        for (i, v) in values.into_iter().enumerate() {
            let env = Env::default();
            let d = v.map_or(Datum::Null, |v| parse(v, ty, &env).unwrap());
            cut.push(&d).unwrap();
            if i < 2 {
                short.push(&d).unwrap();
            }
        }
        cut.truncate(2);
        assert_eq!(cut, short);
    }
}

/// Any ascending choice of rows, of a column of each type.
#[test]
fn a_column_keeps_the_rows_chosen() {
    for seed in 0..60 {
        let mut rng = Rng::new(seed);
        let n = rng.below(200) as usize;
        let (_, batch) = random_batch(&mut rng, n);
        let some = 1 + rng.below(4);
        let rows: Vec<u32> = (0..n as u32).filter(|_| rng.chance(some)).collect();
        for c in &batch.columns {
            let mut kept = c.clone();
            kept.keep(&rows);
            assert_eq!(kept.len(), rows.len());
            let want: Vec<Datum> = rows.iter().map(|&r| c.datum(r as usize)).collect();
            let got: Vec<Datum> = (0..rows.len()).map(|i| kept.datum(i)).collect();
            assert_eq!(format!("{got:?}"), format!("{want:?}"), "seed {seed}");
        }
    }
}

/// Lengths about a word's end, whatever was there; what is dropped does not come back.
#[test]
fn a_bitmap_is_refilled_and_cut() {
    let bit = |i: usize| i.is_multiple_of(3) || i > 60;
    let first = |n: usize| {
        let mut b = Bitmap::default();
        (0..n).for_each(|i| b.push(bit(i)));
        b
    };
    let mut b = Bitmap::all_set(300);
    for len in [0, 1, 63, 64, 65, 128, 130] {
        b.refill((0..len).map(bit));
        assert_eq!(b, first(len));
        for cut in [0, 1, 62, 64, 65, 127, 128, 200] {
            let mut short = b.clone();
            short.truncate(cut);
            let mut want = first(len.min(cut));
            assert_eq!(short, want, "{len} cut to {cut}");
            for b in [&mut short, &mut want] {
                (0..70).for_each(|_| b.push(false));
            }
            assert_eq!(short, want, "{len} cut to {cut}");
        }
    }
}
