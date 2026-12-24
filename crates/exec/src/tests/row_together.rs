//! Long rows are walked side by side: they read, and are refused, as one after the other.

use super::row::columns;
use crate::row::{Block, encode};
use crate::types::{Datum, Field, SqlType};

/// Columns of a fixed width before, between and behind texts, more than a byte of nulls tells of.
fn schema() -> Vec<Field> {
    let types = [
        SqlType::INT4,
        SqlType::TEXT,
        SqlType::INT8,
        SqlType::BOOL,
        SqlType::TEXT,
        SqlType::INT4,
        SqlType::INT4,
        SqlType::TEXT,
        SqlType::INT8,
        SqlType::TEXT,
    ];
    let field = |(i, ty)| Field::new(format!("c{i}"), ty, true);
    types.into_iter().enumerate().map(field).collect()
}

/// Row `i`, its texts up to `long` bytes, with a null in every `nulls`th value, or none for 0.
fn row(i: usize, long: usize, nulls: usize) -> Vec<u8> {
    let datum = |(c, f): (usize, &Field)| {
        let n = i * 31 + c * 7;
        match f.ty {
            _ if nulls > 0 && n.is_multiple_of(nulls) => Datum::Null,
            SqlType::INT4 => Datum::Int4(n as i32),
            SqlType::INT8 => Datum::Int8(n as i64 - 100),
            SqlType::BOOL => Datum::Bool(n.is_multiple_of(2)),
            _ => Datum::Text("é".repeat(n % (long / 2)).into()),
        }
    };
    let schema = schema();
    let row: Vec<Datum> = schema.iter().enumerate().map(datum).collect();
    let mut out = Vec::new();
    encode(&row, &schema, &mut out).unwrap();
    out
}

/// The `wanted` columns of `rows`, walked `step` at a time; texts are copied as the rows are
/// walked if `eager`.
fn read(rows: &[&[u8]], wanted: &[bool], eager: bool, step: usize) -> Result<Vec<String>, String> {
    let schema = schema();
    let mut block = Block::new(&schema, wanted);
    let mut out = vec![String::new(); wanted.len()];
    for rows in rows.chunks(step) {
        let mut cols = columns(&schema);
        block
            .walk(rows, |_| eager)
            .and_then(|()| block.read(rows, &mut cols, None, |_| true))
            .map_err(|e| format!("{e:?}"))?;
        for (out, (col, _)) in out.iter_mut().zip(cols.iter().zip(wanted).filter(|c| *c.1)) {
            (0..rows.len()).for_each(|i| *out += &format!("{:?},", col.datum(i)));
        }
    }
    Ok(out)
}

/// Which columns are read: one behind the texts, a text and what is behind it, all, the first.
fn choices() -> impl Iterator<Item = Vec<bool>> {
    let chosen: [&[usize]; 6] = [&[8], &[0, 4, 6], &[7], &[2, 9], &[1, 3, 5], &[0]];
    let some = chosen.map(|chosen| (0..10).map(|c| chosen.contains(&c)).collect());
    some.into_iter().chain([vec![true; 10]])
}

#[test]
fn rows_side_by_side_read_as_one_after_the_other() {
    for (long, nulls) in [(300, 0), (300, 5), (300, 2), (12, 5)] {
        // The last ones have no null, whatever those before them had.
        let nulls = |i| if i < 50 { nulls } else { 0 };
        let rows: Vec<Vec<u8>> = (0..75).map(|i| row(i, long, nulls(i))).collect();
        let rows: Vec<&[u8]> = rows.iter().map(|r| &r[..]).collect();
        for wanted in choices() {
            for eager in [false, true] {
                let alone = read(&rows, &wanted, eager, 1).unwrap();
                for step in [15, 16, 17, 75] {
                    let got = read(&rows, &wanted, eager, step).unwrap();
                    assert_eq!(got, alone, "{long} {wanted:?} {eager} {step}");
                }
            }
        }
    }
}

#[test]
fn a_damaged_row_among_others_is_refused_as_it_is_alone() {
    let good: Vec<Vec<u8>> = (0..16).map(|i| row(i, 300, 5)).collect();
    let bad = &good[9];
    let mut damaged: Vec<Vec<u8>> = (0..bad.len()).map(|n| bad[..n].to_vec()).collect();
    damaged.push([&bad[..], &[0]].concat());
    // Another number of columns, and each byte of the head and of the first values another.
    damaged.extend((0..40).map(|at| {
        let mut row = bad.clone();
        row[at] ^= 0x81;
        row
    }));
    let mut refused = 0;
    for bad in &damaged {
        let mut rows: Vec<&[u8]> = good.iter().map(|r| &r[..]).collect();
        rows[9] = bad;
        for wanted in choices() {
            for eager in [false, true] {
                let alone = read(&rows, &wanted, eager, 1);
                assert_eq!(read(&rows, &wanted, eager, 16), alone, "{wanted:?} {eager}");
                refused += usize::from(alone.is_err());
            }
        }
    }
    assert!(refused > damaged.len() * 7, "{refused}");
}
