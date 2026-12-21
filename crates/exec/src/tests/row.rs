//! Row values (AC-61): encode then decode equals the input, nulls
//! included; a truncated or damaged value is `XX001`, never a panic.

use crate::batch::Column;
use crate::error::SqlState;
use crate::row::{decode_into, encode};
use crate::testgen::{Rng, random_batch};
use crate::types::{Datum, Field, Numeric, SqlType};

fn columns(schema: &[Field]) -> Vec<Column> {
    schema
        .iter()
        .map(|f| Column::with_capacity(f.ty, 4).unwrap())
        .collect()
}

#[test]
fn rows_round_trip_through_columns() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed);
        let n = 1 + rng.below(30) as usize;
        let (schema, batch) = random_batch(&mut rng, n);
        // Every other column skipped on some seeds: skipping must still
        // consume the value.
        let wanted: Vec<bool> = (0..schema.len())
            .map(|i| seed % 2 == 0 || i % 2 == 0)
            .collect();
        let mut cols = columns(&schema);
        let mut buf = Vec::new();
        for i in 0..n {
            buf.clear();
            let row = batch.row(i);
            encode(&row, &schema, &mut buf).unwrap();
            decode_into(&buf, &schema, &wanted, &mut cols).unwrap();
        }
        for (c, col) in cols.iter().enumerate() {
            if !wanted[c] {
                assert!(col.is_empty());
                continue;
            }
            for i in 0..n {
                // Debug text, where NaN equals NaN.
                let (got, want) = (
                    format!("{:?}", col.datum(i)),
                    format!("{:?}", batch.columns[c].datum(i)),
                );
                assert_eq!(got, want, "seed {seed} col {c} row {i}");
            }
        }
    }
}

#[test]
fn damaged_values_are_errors_not_panics() {
    let schema = [
        Field::new("a", SqlType::INT4, true),
        Field::new("t", SqlType::TEXT, true),
        Field::new("n", SqlType::NUMERIC, true),
        Field::new("b", SqlType::BOOL, true),
    ];
    let row = [
        Datum::Int4(7),
        Datum::Text("héllo".into()),
        Datum::Numeric(Numeric::from_i64(3)),
        Datum::Bool(true),
    ];
    let mut good = Vec::new();
    encode(&row, &schema, &mut good).unwrap();
    let all = [true; 4];
    for cut in 0..good.len() {
        let mut cols = columns(&schema);
        let e = decode_into(&good[..cut], &schema, &all, &mut cols).unwrap_err();
        assert_eq!(e.state, SqlState::DataCorrupted, "cut at {cut}");
    }
    let mut long = good.clone();
    long.push(0);
    assert_eq!(
        decode_into(&long, &schema, &all, &mut columns(&schema))
            .unwrap_err()
            .state,
        SqlState::DataCorrupted
    );
    // Every single-byte change: an error or some row, never a panic.
    let mut rng = Rng::new(9);
    for i in 0..good.len() {
        for _ in 0..8 {
            let mut bad = good.clone();
            bad[i] ^= 1 << rng.below(8);
            let _ = decode_into(&bad, &schema, &all, &mut columns(&schema));
        }
    }
    // Specific damage: a wrong column count, a bad boolean, bad UTF-8.
    let mut wrong = good.clone();
    wrong[0] = 3;
    assert_eq!(
        decode_into(&wrong, &schema, &all, &mut columns(&schema))
            .unwrap_err()
            .state,
        SqlState::DataCorrupted
    );
    let mut b = good.clone();
    *b.last_mut().unwrap() = 2;
    assert_eq!(
        decode_into(&b, &schema, &all, &mut columns(&schema))
            .unwrap_err()
            .state,
        SqlState::DataCorrupted
    );
    let mut u = good.clone();
    let at = 2 + 1 + 4 + 4 + 1; // count, bitmap, int4, length, then the second byte of "é"
    u[at] = 0xFF;
    assert_eq!(
        decode_into(&u, &schema, &all, &mut columns(&schema))
            .unwrap_err()
            .state,
        SqlState::DataCorrupted
    );
}

#[test]
fn encoding_checks_the_row_against_the_schema() {
    let schema = [Field::new("a", SqlType::INT4, true)];
    let mut out = Vec::new();
    assert_eq!(
        encode(&[], &schema, &mut out).unwrap_err().state,
        SqlState::DataCorrupted
    );
    assert_eq!(
        encode(&[Datum::Text("x".into())], &schema, &mut out)
            .unwrap_err()
            .state,
        SqlState::DatatypeMismatch
    );
    encode(&[Datum::Null], &schema, &mut out).unwrap();
    assert_eq!(out, vec![1, 0, 1]);
}
