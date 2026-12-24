//! Row values (AC-61): encode then decode equals the input, nulls
//! included; a truncated or damaged value is `XX001`, never a panic.

use crate::batch::Column;
use crate::error::{ExecError, SqlState};
use crate::row::{Block, Decoder, Gathered, decode_into, encode};
use crate::scalar::json::jsonb_in;
use crate::testgen::{Rng, random_batch, value};
use crate::types::array::{Dim, build};
use crate::types::{Datum, Field, Numeric, SqlType, TypeKind};

pub(super) fn columns(schema: &[Field]) -> Vec<Column> {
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
fn a_value_of_every_kind_is_read_back() {
    let mut rng = Rng::new(3);
    for kind in TypeKind::ALL.into_iter().filter(|k| k.array().is_some()) {
        let schema = [Field::new("a", SqlType::of(kind), true)];
        let mut cols = columns(&schema);
        let rows: Vec<Datum> = (0..20).map(|_| value(&mut rng, kind)).collect();
        for d in &rows {
            let mut b = Vec::new();
            encode(std::slice::from_ref(d), &schema, &mut b).unwrap();
            decode_into(&b, &schema, &[true], &mut cols).unwrap();
        }
        let got: Vec<Datum> = (0..rows.len()).map(|i| cols[0].datum(i)).collect();
        assert_eq!(format!("{got:?}"), format!("{rows:?}"), "{kind:?}");
    }
}

#[test]
fn damaged_values_are_errors_not_panics() {
    let schema = [
        Field::new("a", SqlType::INT4, true),
        Field::new("t", SqlType::TEXT, true),
        Field::new("n", SqlType::NUMERIC, true),
        Field::new("j", SqlType::JSONB, true),
        Field::new("b", SqlType::BOOL, true),
    ];
    let row = [
        Datum::Int4(7),
        Datum::Text("héllo".into()),
        Datum::Numeric(Numeric::from_i64(3)),
        jsonb_in(r#"{"a": [1, "x", {}]}"#, None).unwrap(),
        Datum::Bool(true),
    ];
    let mut good = Vec::new();
    encode(&row, &schema, &mut good).unwrap();
    let all = [true; 5];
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
    // The document's last byte says what it is.
    let mut j = good.clone();
    let at = j.len() - 2;
    j[at] = 0xF0;
    let e = decode_into(&j, &schema, &all, &mut columns(&schema)).unwrap_err();
    assert_eq!(e.state, SqlState::DataCorrupted);
    assert_eq!(e.message, "corrupt row value: a malformed jsonb document");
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

/// A decoder reused across batches, as a scan does: each batch's validity
/// matches its rows whether earlier batches had nulls or not.
#[test]
fn a_decoder_keeps_validity_right_across_batches() {
    let schema = [
        Field::new("a", SqlType::INT4, true),
        Field::new("s", SqlType::TEXT, true),
        Field::new("skip", SqlType::INT8, true),
    ];
    let wanted = [true, true, false];
    let mut d = Decoder::new(&schema, &wanted).unwrap();
    let mut cols = columns(&schema);
    let mut rng = Rng::new(5);
    let mut buf = Vec::new();
    // Batches with no nulls between ones with nulls, of lengths around a
    // bitmap word.
    for (batch, n) in [(0, 70), (1, 64), (2, 130), (3, 1), (4, 65)] {
        for c in cols.iter_mut() {
            c.values.clear();
            if let Some(b) = &mut c.validity {
                b.clear();
            }
        }
        d.restart();
        let mut want = Vec::new();
        for i in 0..n {
            let null = batch % 2 == 0 && rng.below(3) == 0;
            let row = if null {
                [Datum::Null, Datum::Null, Datum::Null]
            } else {
                [
                    Datum::Int4(i),
                    Datum::Text(format!("v{i}").into()),
                    Datum::Int8(i64::from(i)),
                ]
            };
            buf.clear();
            encode(&row, &schema, &mut buf).unwrap();
            d.row(&buf, &mut cols).unwrap();
            want.push(row);
        }
        d.finish(&mut cols);
        assert!(cols[2].is_empty());
        for (i, row) in want.iter().enumerate() {
            for c in 0..2 {
                assert_eq!(
                    format!("{:?}", cols[c].datum(i)),
                    format!("{:?}", row[c]),
                    "batch {batch} row {i} col {c}"
                );
            }
        }
    }
    // A row that fails leaves its noted nulls to `restart`.
    let mut cols = columns(&schema);
    buf.clear();
    encode(&[Datum::Null, Datum::Null, Datum::Null], &schema, &mut buf).unwrap();
    buf.push(0);
    assert!(d.row(&buf, &mut cols).is_err());
    d.restart();
    d.finish(&mut cols);
    assert!(cols[0].validity.is_none());
}

/// A cursor over encoded rows, as a scan's source hands them out.
pub(super) struct Encoded(pub(super) Vec<Vec<u8>>, pub(super) usize);

impl crate::ops::RowCursor for Encoded {
    fn next_row(&mut self) -> crate::error::Result<Option<&[u8]>> {
        self.1 += 1;
        Ok(self.0.get(self.1 - 1).map(Vec::as_slice))
    }
}

/// Schemas of every column order, runs of up to 12 fixed-width columns
/// first (the decoder reads at most 8 by their null byte, from the 65th row of a batch), decoded a
/// batch at a time from a cursor: the values, nulls included, are the
/// input's, the batches split anywhere.
#[test]
fn rows_decode_in_batches_whatever_the_column_order() {
    use crate::testgen::{schema, value};
    let all = schema();
    let fixed: Vec<_> = all
        .iter()
        .filter(|f| !matches!(f.ty.kind.name(), "text" | "bytea" | "bpchar"))
        .cloned()
        .collect();
    for seed in 0..200 {
        let mut rng = Rng::new(seed);
        let lead = rng.below(13) as usize;
        let mut s: Vec<Field> = (0..lead).map(|_| rng.pick(&fixed)).collect();
        for _ in 0..rng.below(6) {
            s.push(rng.pick(&all));
        }
        if s.is_empty() {
            s.push(rng.pick(&all));
        }
        let wanted: Vec<bool> = s.iter().map(|_| !rng.chance(4)).collect();
        let n = 1 + rng.below(300) as usize;
        let rows: Vec<Vec<Datum>> = (0..n)
            .map(|_| {
                s.iter()
                    .map(|f| {
                        if rng.chance(3) {
                            Datum::Null
                        } else {
                            value(&mut rng, f.ty.kind)
                        }
                    })
                    .collect()
            })
            .collect();
        let encoded = rows
            .iter()
            .map(|r| {
                let mut b = Vec::new();
                encode(r, &s, &mut b).unwrap();
                b
            })
            .collect();
        let mut cursor = Encoded(encoded, 0);
        let mut gathered = Gathered::default();
        let mut block = Block::new(&s, &wanted);
        let mut done = 0;
        let mut cols = columns(&s);
        while done < n {
            let max = 1 + rng.below(150) as usize;
            let mut lie = Vec::new();
            gathered.fill(&mut cursor, max, &mut lie).unwrap();
            assert_eq!(lie.len(), max.min(n - done), "seed {seed}");
            // Some columns of every row, then the others of a few.
            let first: Vec<bool> = s.iter().map(|_| rng.chance(2)).collect();
            block.walk(&lie, |c| first[c]).unwrap();
            let few: Vec<u32> = (0..lie.len() as u32).filter(|_| rng.chance(2)).collect();
            let whole: Vec<u32> = (0..lie.len() as u32).collect();
            block.read(&lie, &mut cols, None, |c| first[c]).unwrap();
            if rng.chance(2) {
                block.walk_some(&lie, &few, |c| !first[c]).unwrap();
            }
            block
                .read(&lie, &mut cols, Some(&few), |c| !first[c])
                .unwrap();
            for (c, col) in cols.iter().enumerate() {
                let picks = match (wanted[c], first[c]) {
                    (false, _) => &[],
                    (true, true) => &whole[..],
                    (true, false) => &few[..],
                };
                assert_eq!(col.len(), picks.len());
                for (i, &r) in picks.iter().enumerate() {
                    assert_eq!(
                        format!("{:?}", col.datum(i)),
                        format!("{:?}", rows[done + r as usize][c]),
                        "seed {seed} col {c} row {}",
                        done + r as usize
                    );
                }
            }
            done += lie.len();
        }
    }
}

/// Rows are gathered up to 256 KiB, whatever their number, and one that is larger is still taken.
#[test]
fn a_batch_of_large_rows_is_cut() {
    let schema = [Field::new("t", SqlType::TEXT, true)];
    let row = |len: usize| {
        let mut b = Vec::new();
        encode(&[Datum::Text("x".repeat(len).into())], &schema, &mut b).unwrap();
        b
    };
    let mut cursor = Encoded(vec![row(100_000), row(3 << 20), row(1), row(2)], 0);
    let mut gathered = Gathered::default();
    let mut block = Block::new(&schema, &[true]);
    let mut cols = columns(&schema);
    for want in [&[100_000, 3 << 20][..], &[1, 2], &[]] {
        let mut lie = Vec::new();
        gathered.fill(&mut cursor, 1024, &mut lie).unwrap();
        block.walk(&lie, |_| true).unwrap();
        block.read(&lie, &mut cols, None, |_| true).unwrap();
        let got: Vec<usize> = (0..lie.len())
            .map(|i| cols[0].values.bytes(i).len())
            .collect();
        assert_eq!(got, want);
    }
}

/// Decodes `bad` as the first row of a batch, and behind so many `good` ones that the leading
/// columns are read by their offsets: the error of both.
fn refused(good: &[u8], bad: &[u8], schema: &[Field]) -> SqlState {
    let all = vec![true; schema.len()];
    let first = decode_into(bad, schema, &all, &mut columns(schema)).unwrap_err();
    let mut rows = vec![good; 70];
    rows.push(bad);
    let mut block = Block::new(schema, &all);
    let later = block
        .walk(&rows, |_| true)
        .and_then(|()| block.read(&rows, &mut columns(schema), None, |_| true));
    assert_eq!(first.state, later.unwrap_err().state);
    first.state
}

/// Nine fixed-width columns, then a string: every cut of a row, nulls in
/// the first eight or not, is `XX001`.
#[test]
fn a_cut_row_with_a_fixed_prefix_is_an_error() {
    let mut schema: Vec<Field> = (0..9)
        .map(|i| Field::new(format!("c{i}"), SqlType::INT8, true))
        .collect();
    schema.push(Field::new("t", SqlType::TEXT, true));
    let all = vec![true; schema.len()];
    for nulls in [0u32, 0b1010_0101, 0b1_1111_1111] {
        let row: Vec<Datum> = (0..10)
            .map(|i| {
                if nulls >> i & 1 == 1 {
                    Datum::Null
                } else if i == 9 {
                    Datum::Text("abc".into())
                } else {
                    Datum::Int8(i64::from(i) * 1000 - 3)
                }
            })
            .collect();
        let mut good = Vec::new();
        encode(&row, &schema, &mut good).unwrap();
        let mut cols = columns(&schema);
        decode_into(&good, &schema, &all, &mut cols).unwrap();
        for (c, want) in row.iter().enumerate() {
            assert_eq!(format!("{:?}", cols[c].datum(0)), format!("{want:?}"));
        }
        for cut in 0..good.len() {
            assert_eq!(
                refused(&good, &good[..cut], &schema),
                SqlState::DataCorrupted,
                "nulls {nulls:b} cut {cut}"
            );
        }
    }
}

/// A row that has another number of columns than its table, or than the batch it goes to, though
/// none of its bytes is missing or left over.
#[test]
fn a_row_of_another_width_is_an_error() {
    let schema = [0, 1].map(|i| Field::new(format!("c{i}"), SqlType::TEXT, true));
    let row = |count: u8, cols: &mut [Column]| {
        let mut d = Decoder::new(&schema, &[true, true]).unwrap();
        d.row(&[count, 0, 0b11], cols).map_err(|e| e.state)
    };
    let mut cols = columns(&schema);
    assert_eq!(row(2, &mut cols), Ok(()));
    for (count, room) in [(1, 2), (3, 2), (2, 1)] {
        let got = row(count, &mut cols[..room]);
        assert_eq!(got, Err(SqlState::DataCorrupted), "{count} into {room}");
    }
}

/// A boolean byte past 1 among the leading fixed-width columns, read by
/// offset, is `XX001` as it is after a string.
#[test]
fn a_bad_boolean_in_the_fixed_prefix_is_an_error() {
    let schema = [
        Field::new("b", SqlType::BOOL, true),
        Field::new("a", SqlType::INT4, true),
        Field::new("t", SqlType::TEXT, true),
    ];
    let mut buf = Vec::new();
    let row = [Datum::Bool(true), Datum::Int4(5), Datum::Text("x".into())];
    encode(&row, &schema, &mut buf).unwrap();
    let good = buf.clone();
    buf[3] = 2; // count, bitmap, then the boolean
    assert_eq!(refused(&good, &buf, &schema), SqlState::DataCorrupted);
}

/// Bytes that are no address, alone and in an array: bits past the width, bits of the host in a
/// network, a family there is not, too few bytes, and a number past 48 bits.
#[test]
fn a_damaged_address_is_an_error() {
    let net = |k, b: &[u8]| Datum::Packed(k, b.into());
    let bad = [
        net(TypeKind::Cidr, &[2, 10, 0, 0, 0, 255]),
        net(TypeKind::Inet, &[2, 10, 0, 0, 0, 33]),
        net(TypeKind::Cidr, &[2, 10, 0, 0, 0, 8, 0, 0, 0, 1]),
        net(TypeKind::Inet, &[4, 10, 0, 0, 0, 8]),
        net(TypeKind::Inet, &[2, 10, 0, 0]),
        net(TypeKind::Inet, &[2, 10, 0, 0, 0, 8, 0, 0, 1]),
        net(TypeKind::Inet, &[]),
        Datum::Word(TypeKind::Macaddr, 1 << 48),
        Datum::Word(TypeKind::Macaddr, -1),
        net(TypeKind::Bit, &[0b1010_0000, 6]),
        net(TypeKind::Varbit, &[128, 8]),
        net(TypeKind::Varbit, &[]),
        net(TypeKind::Vector, &[0; 6]),
        net(TypeKind::Vector, &[]),
    ];
    let good = [
        net(TypeKind::Inet, &[2, 10, 0, 0, 0, 8, 0, 0, 0, 1]),
        Datum::Word(TypeKind::Macaddr, (1 << 48) - 1),
        Datum::Word(TypeKind::Macaddr8, -1),
        net(TypeKind::Bit, &[0b1010_0000, 5]),
        net(TypeKind::Varbit, &[0]),
        net(TypeKind::Vector, &[0; 8]),
    ];
    let one = Dim { len: 1, lower: 1 };
    let bad = bad.iter().zip([false; 14]);
    for (d, whole) in bad.chain(good.iter().zip([true; 6])) {
        let kind = d.kind().unwrap();
        let array = build::<ExecError>(kind, &[one], |_| Ok(d.clone())).unwrap();
        let of = SqlType::of(kind.array().unwrap());
        for (d, ty) in [(d.clone(), SqlType::of(kind)), (Datum::Array(array), of)] {
            // The column after it is not looked at with it.
            let schema = [
                Field::new("a", ty, true),
                Field::new("b", SqlType::INT4, true),
            ];
            let mut b = Vec::new();
            encode(&[d.clone(), Datum::Int4(-1)], &schema, &mut b).unwrap();
            let got = decode_into(&b, &schema, &[true; 2], &mut columns(&schema));
            let state = got.map_err(|e| e.state);
            assert_eq!(state.is_ok(), whole, "{d:?}");
            assert!(whole || state == Err(SqlState::DataCorrupted), "{d:?}");
            // So too in a column, beside a null.
            let mut null = Vec::new();
            encode(&[Datum::Null, Datum::Int4(1)], &schema, &mut null).unwrap();
            for rows in [&[&b[..]][..], &[&null, &b]] {
                let mut block = Block::new(&schema, &[true; 2]);
                block.walk(rows, |_| true).unwrap();
                let got = block.read(rows, &mut columns(&schema), None, |_| true);
                assert_eq!(got.map_err(|e| e.state), state, "{d:?}");
            }
        }
    }
}
