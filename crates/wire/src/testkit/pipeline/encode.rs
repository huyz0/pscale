//! Rows to column batches, and `Bind` parameters to text, for the
//! `libpq_pipeline` engine.

use crate::engine::{Field, Format, Params};
use crate::error::PgError;
use crate::output::Output;
use crate::rows::{Batch, Column, Values};

use super::sql::{BOOL, INT4, INT8, V};

/// Writes `rows`, one column per field, typed by the field.
pub(super) fn emit(out: &mut Output<'_>, fields: &[Field], rows: &[Vec<V>]) {
    let n = rows.len();
    let mut validity: Vec<Vec<u8>> = Vec::new();
    let mut i4: Vec<Vec<i32>> = Vec::new();
    let mut i8s: Vec<Vec<i64>> = Vec::new();
    let mut bools: Vec<Vec<u8>> = Vec::new();
    let mut texts: Vec<(Vec<u32>, Vec<u8>)> = Vec::new();
    for c in 0..fields.len() {
        let mut valid = vec![0u8; n.div_ceil(8)];
        let (mut a, mut b, mut bits) = (Vec::new(), Vec::new(), vec![0u8; n.div_ceil(8)]);
        let (mut offsets, mut data) = (vec![0u32], Vec::new());
        for (r, row) in rows.iter().enumerate() {
            let v = &row[c];
            if *v != V::Null {
                valid[r / 8] |= 1 << (r % 8);
            }
            match v {
                V::I4(x) => a.push(*x),
                V::I8(x) => b.push(*x),
                V::Bool(x) => bits[r / 8] |= u8::from(*x) << (r % 8),
                V::Text(s) => data.extend_from_slice(s.as_bytes()),
                V::Null => {}
            }
            if *v == V::Null {
                a.push(0);
                b.push(0);
            }
            offsets.push(data.len() as u32);
        }
        validity.push(valid);
        i4.push(a);
        i8s.push(b);
        bools.push(bits);
        texts.push((offsets, data));
    }
    let columns: Vec<Column<'_>> = fields
        .iter()
        .enumerate()
        .map(|(c, f)| Column {
            values: match f.type_oid {
                INT4 => Values::Int32(&i4[c]),
                INT8 => Values::Int64(&i8s[c]),
                BOOL => Values::Bool(&bools[c]),
                _ => Values::Text {
                    offsets: &texts[c].0,
                    data: &texts[c].1,
                },
            },
            validity: Some(&validity[c]),
        })
        .collect();
    out.batch(&Batch {
        columns: &columns,
        rows: n,
        selection: None,
    });
}

pub(super) fn param_values(
    params: Params<'_>,
    types: &[u32],
) -> Result<Vec<Option<String>>, PgError> {
    params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let Some(b) = p.value else { return Ok(None) };
            let ty = types.get(i).copied().unwrap_or(INT4);
            // Postgres names the parameter being converted in `W`.
            let at = format!("unnamed portal parameter ${}", i + 1);
            Ok(Some(match p.format {
                Format::Binary => {
                    let want = if ty == INT8 { 8 } else { 4 };
                    if b.len() < want {
                        return Err(
                            PgError::error(*b"08P01", "insufficient data left in message")
                                .with_context(at),
                        );
                    }
                    if b.len() > want {
                        return Err(PgError::error(
                            *b"22P03",
                            format!("incorrect binary data format in bind parameter {}", i + 1),
                        )
                        .with_context(at));
                    }
                    let mut v = [0u8; 8];
                    v[8 - want..].copy_from_slice(b);
                    let n = i64::from_be_bytes(v);
                    if want == 4 {
                        (n as i32).to_string()
                    } else {
                        n.to_string()
                    }
                }
                Format::Text => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if (ty == INT4 || ty == INT8) && s.trim().parse::<i64>().is_err() {
                        let name = if ty == INT8 { "bigint" } else { "integer" };
                        // `log_parameter_max_length_on_error` is 0: the value shows as `...`.
                        return Err(PgError::error(
                            *b"22P02",
                            format!("invalid input syntax for type {name}: \"{s}\""),
                        )
                        .with_context(format!("{at} = '...'")));
                    }
                    s
                }
            }))
        })
        .collect()
}
