//! Row values: one table row as the bytes a key-value version stores, and
//! back into a batch's columns.
//!
//! Layout, little-endian: the column count (`u16`), a null bitmap of
//! `ceil(count / 8)` bytes (bit set = null, least significant first), then
//! each non-null value in column order: `bool` 1 byte, `int2` 2, `int4` and
//! `date` 4, `int8`, `timestamp` and `float8` 8, `numeric` a 16-byte
//! mantissa and a 2-byte scale, strings a `u32` length and the UTF-8 bytes.
//! Decoding appends straight into column buffers: no value is built on the
//! heap per row, and a short or malformed value is `XX001`, never a panic.

use crate::batch::{Bitmap, Column, Values, offset};
use crate::error::{ExecError, Result, SqlState};
use crate::types::{Datum, Field, Numeric, TypeKind};

/// Appends the encoding of `row` (one value per field of `schema`); on an
/// error `out` is left as it was.
pub fn encode(row: &[Datum], schema: &[Field], out: &mut Vec<u8>) -> Result<()> {
    let before = out.len();
    let r = encode_row(row, schema, out);
    if r.is_err() {
        out.truncate(before);
    }
    r
}

fn encode_row(row: &[Datum], schema: &[Field], out: &mut Vec<u8>) -> Result<()> {
    if row.len() != schema.len() {
        return Err(corrupt(format!(
            "{} values for {} columns",
            row.len(),
            schema.len()
        )));
    }
    let n = u16::try_from(row.len()).map_err(|_| corrupt("more than 65,535 columns".into()))?;
    out.extend_from_slice(&n.to_le_bytes());
    let start = out.len();
    out.resize(start + row.len().div_ceil(8), 0);
    for (i, d) in row.iter().enumerate() {
        if d.is_null() {
            out[start + i / 8] |= 1 << (i % 8);
            continue;
        }
        match (schema[i].ty.kind, d) {
            (TypeKind::Bool, Datum::Bool(b)) => out.push(u8::from(*b)),
            (TypeKind::Int2, Datum::Int2(x)) => out.extend_from_slice(&x.to_le_bytes()),
            (TypeKind::Int4, Datum::Int4(x)) | (TypeKind::Date, Datum::Date(x)) => {
                out.extend_from_slice(&x.to_le_bytes())
            }
            (TypeKind::Int8, Datum::Int8(x)) | (TypeKind::Timestamp, Datum::Timestamp(x)) => {
                out.extend_from_slice(&x.to_le_bytes());
            }
            (TypeKind::Float8, Datum::Float8(x)) => out.extend_from_slice(&x.to_le_bytes()),
            (TypeKind::Numeric, Datum::Numeric(x)) => {
                out.extend_from_slice(&x.mantissa.to_le_bytes());
                out.extend_from_slice(&x.scale.to_le_bytes());
            }
            (TypeKind::Text | TypeKind::Varchar, Datum::Text(s)) => {
                let len =
                    u32::try_from(s.len()).map_err(|_| corrupt("a value past 4 GiB".into()))?;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            (k, d) => {
                return Err(ExecError::new(
                    SqlState::DatatypeMismatch,
                    format!("{d:?} does not fit a column of type {}", k.name()),
                ));
            }
        }
    }
    Ok(())
}

fn corrupt(what: String) -> ExecError {
    ExecError::new(
        SqlState::DataCorrupted,
        format!("corrupt row value: {what}"),
    )
}

/// A cursor over one encoded value.
struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&e| e <= self.b.len())
            .ok_or_else(|| corrupt("truncated".into()))?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }

    #[inline]
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let s = self.take(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(s);
        Ok(a)
    }
}

/// Decodes one row value and appends it to `cols`, which hold the table's
/// columns in order (`cols[i]` has `schema[i]`'s type). Only the columns
/// whose `wanted` flag is set are appended to; the rest are skipped.
pub fn decode_into(
    bytes: &[u8],
    schema: &[Field],
    wanted: &[bool],
    cols: &mut [Column],
) -> Result<()> {
    let mut r = Reader { b: bytes, at: 0 };
    let n = usize::from(u16::from_le_bytes(r.array()?));
    if n != schema.len() {
        return Err(corrupt(format!(
            "{n} columns where the table has {}",
            schema.len()
        )));
    }
    let nulls = r.take(n.div_ceil(8))?;
    for i in 0..n {
        let null = nulls[i / 8] >> (i % 8) & 1 == 1;
        let keep = wanted[i];
        if null {
            if keep {
                push_null(&mut cols[i]);
            }
            continue;
        }
        let kind = schema[i].ty.kind;
        let width = match kind {
            TypeKind::Bool => 1,
            TypeKind::Int2 => 2,
            TypeKind::Int4 | TypeKind::Date => 4,
            TypeKind::Int8 | TypeKind::Timestamp | TypeKind::Float8 => 8,
            TypeKind::Numeric => 18,
            TypeKind::Text | TypeKind::Varchar => {
                usize::try_from(u32::from_le_bytes(r.array()?)).unwrap_or(usize::MAX)
            }
            k => return Err(ExecError::unsupported(format!("type {}", k.name()))),
        };
        let v = r.take(width)?;
        if !keep {
            continue;
        }
        let c = &mut cols[i];
        let len = c.len();
        match &mut c.values {
            Values::Bool(out) => out.push(match v[0] {
                0 | 1 => v[0],
                _ => return Err(corrupt("a boolean byte past 1".into())),
            }),
            Values::I16(out) => out.push(i16::from_le_bytes([v[0], v[1]])),
            Values::I32(out) => out.push(i32::from_le_bytes([v[0], v[1], v[2], v[3]])),
            Values::I64(out) => out.push(i64::from_le_bytes(
                v.try_into().map_err(|_| corrupt("width".into()))?,
            )),
            Values::F64(out) => out.push(f64::from_le_bytes(
                v.try_into().map_err(|_| corrupt("width".into()))?,
            )),
            Values::Numeric(out) => {
                let mantissa =
                    i128::from_le_bytes(v[..16].try_into().map_err(|_| corrupt("width".into()))?);
                let scale = u16::from_le_bytes([v[16], v[17]]);
                out.push(Numeric { mantissa, scale });
            }
            Values::Bytes { offsets, data } => {
                if std::str::from_utf8(v).is_err() {
                    return Err(corrupt("a string that is not UTF-8".into()));
                }
                data.extend_from_slice(v);
                offsets.push(offset(data.len())?);
            }
        }
        if let Some(bits) = &mut c.validity {
            debug_assert_eq!(bits.len(), len);
            bits.push(true);
        }
    }
    if r.at != bytes.len() {
        return Err(corrupt(format!(
            "{} bytes past the last column",
            bytes.len() - r.at
        )));
    }
    Ok(())
}

/// Appends a null without building a value.
fn push_null(c: &mut Column) {
    let n = c.len();
    match &mut c.values {
        Values::Bool(v) => v.push(0),
        Values::I16(v) => v.push(0),
        Values::I32(v) => v.push(0),
        Values::I64(v) => v.push(0),
        Values::F64(v) => v.push(0.0),
        Values::Numeric(v) => v.push(Numeric::from_i64(0)),
        Values::Bytes { offsets, .. } => offsets.push(offsets.last().copied().unwrap_or(0)),
    }
    c.validity
        .get_or_insert_with(|| Bitmap::all_set(n))
        .push(false);
}
