//! Row values: one table row as the bytes a key-value version stores, and
//! back into a batch's columns.
//!
//! Layout, little-endian: the column count (`u16`), a null bitmap of
//! `ceil(count / 8)` bytes (bit set = null, least significant first), then
//! each non-null value in column order: `bool` 1 byte, `int2` 2, `int4` and
//! `date` 4, `float4` and `oid` 4, `int8`, `timestamp` and `float8` 8, `uuid`
//! its 16 bytes, `numeric` a 16-byte mantissa and a 2-byte scale, strings a
//! `u32` length and the UTF-8 bytes (`char(n)` with its padding), `bytea` the
//! same with any bytes, an array the same with those of `types::array`, `json`
//! its text and `jsonb` the bytes of `types::jsonb`, `inet` and `cidr` those of
//! `scalar::net`, `macaddr` and `macaddr8` the 8 bytes of their number in a
//! column (`scalar::mac`), `money` its 8 of cents, `"char"` its byte.
//! Decoding appends straight into column buffers: no value is built on the
//! heap per row, and a short or malformed value is `XX001`, never a panic.

mod block;
mod fields;
mod late;
mod place;
mod places;
mod short;
mod step;
mod together;
mod write;

use self::step::{Step, fixed};
use crate::batch::{Bitmap, Column, Values, offset, push_default};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::bits::Bits;
use crate::scalar::net::Net;
use crate::scalar::search;
use crate::scalar::vector::Vector;
use crate::types::array::ArrayRef;
use crate::types::jsonb::JsonbRef;
use crate::types::packed;
use crate::types::record::RecordRef;
use crate::types::{Datum, Field, TypeKind};

mod prefix;

pub use block::Block;
pub(crate) use block::room;
pub use fields::Fields;
pub use late::{Gathered, Late};
pub use place::Place;
pub use places::Places;
pub use short::{Lacked, Short};
pub use write::Writer;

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

/// Appends what the rows of a table begin with if just the `wanted` columns, a flag each, are not null:
/// their values, in the table's order, make it a row. [`set_null`] is for one that is null.
pub fn begin(wanted: &[bool], out: &mut Vec<u8>) -> Result<()> {
    let n = u16::try_from(wanted.len()).map_err(|_| corrupt("more than 65,535 columns".into()))?;
    out.extend_from_slice(&n.to_le_bytes());
    let null = |w: &[bool]| (0..w.len()).fold(0, |b, i| b | u8::from(!w[i]) << i);
    out.extend(wanted.chunks(8).map(null));
    Ok(())
}

/// Notes that `column` of `row`, which has no value for it, is null.
#[inline]
pub fn set_null(row: &mut [u8], column: usize) {
    row[2 + column / 8] |= 1 << (column % 8);
}

/// Appends the value of a column of this type, whose bytes [`Places::find`] gave of a row, as a row has it.
#[inline]
pub fn put(kind: TypeKind, value: &[u8], out: &mut Vec<u8>) -> Result<()> {
    if packed::width(kind).is_none() {
        let len = u32::try_from(value.len()).map_err(|_| corrupt("4 GiB in a value".into()))?;
        out.extend_from_slice(&len.to_le_bytes());
    }
    out.extend_from_slice(value);
    Ok(())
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
        let ty = schema[i].ty;
        if !d.fits(ty) {
            return Err(ExecError::new(
                SqlState::DatatypeMismatch,
                format!("{d:?} does not fit a column of type {}", ty.kind.name()),
            ));
        }
        match d.bytes() {
            Some(b) => push_bytes(out, b)?,
            None => packed::pack(d, out),
        }
    }
    Ok(())
}

/// A `u32` length and the bytes.
fn push_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    let len = u32::try_from(b.len()).map_err(|_| corrupt("a value past 4 GiB".into()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

#[cold]
fn corrupt(what: String) -> ExecError {
    ExecError::new(
        SqlState::DataCorrupted,
        format!("corrupt row value: {what}"),
    )
}

/// A cursor over one encoded value: the bytes not read yet.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.rest.len() {
            return Err(truncated());
        }
        let (s, rest) = self.rest.split_at(n);
        self.rest = rest;
        Ok(s)
    }

    /// A string's `u32` length.
    #[inline]
    fn len(&mut self) -> Result<usize> {
        Ok(usize::try_from(u32::from_le_bytes(self.array()?)).unwrap_or(usize::MAX))
    }

    #[inline]
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (a, rest) = self.rest.split_first_chunk::<N>().ok_or_else(truncated)?;
        self.rest = rest;
        Ok(*a)
    }
}

/// Fails if `v`, a value read by `step`, is none of its kind.
fn valid_bytes(step: Step, v: &[u8]) -> Result<()> {
    let (whole, what) = match step {
        // ASCII, checked a word at a time inline, is UTF-8.
        Step::Bytes => (
            v.is_ascii() || std::str::from_utf8(v).is_ok(),
            "a string that is not UTF-8",
        ),
        Step::Bytea => (true, ""),
        Step::Jsonb => (JsonbRef::checked(v).is_some(), "a malformed jsonb document"),
        Step::Packed(kind @ (TypeKind::Bit | TypeKind::Varbit)) if Bits::checked(v).is_none() => {
            return Err(corrupt(format!("a malformed {}", kind.name())));
        }
        Step::Packed(TypeKind::Bit | TypeKind::Varbit) => (true, ""),
        Step::Packed(TypeKind::Vector) => (Vector::checked(v).is_some(), "a malformed vector"),
        // No table has one, and what a query keeps is not read back by this.
        Step::Packed(TypeKind::Record) => (RecordRef::new(v).is_some(), "a malformed record"),
        Step::Packed(kind) if search::is(kind) => {
            if !search::is_whole(kind, v) {
                return Err(corrupt(format!("a malformed {}", kind.name())));
            }
            (true, "")
        }
        Step::Packed(kind) if let Some(element) = kind.vector_element() => (
            ArrayRef::checked_vector(v, element).is_some(),
            "a malformed vector of numbers",
        ),
        Step::Packed(kind) => {
            if Net::checked(v, kind).is_none() {
                return Err(corrupt(format!("a malformed {}", kind.name())));
            }
            (true, "")
        }
        Step::Array(element) => (ArrayRef::checked(v, element).is_some(), "a malformed array"),
        _ => (false, "a column of another type"),
    };
    if whole {
        Ok(())
    } else {
        Err(corrupt(what.into()))
    }
}

/// Whether each value that `is_there` is one of `kind`, a type whose values are bytes: those of the `i`th lie in
/// `data` from `offsets[i]` to the next.
pub(crate) fn are_whole(
    kind: TypeKind,
    (offsets, data): (&[u32], &[u8]),
    is_there: impl Fn(usize) -> bool,
) -> bool {
    let step = Step::of(kind, true);
    match step {
        Step::Bytea => return true,
        Step::Bytes if block::all_utf8(offsets, data) => return true,
        _ => {}
    }
    let mut each = offsets.windows(2).enumerate();
    each.all(|(i, w)| {
        !is_there(i) || valid_bytes(step, &data[w[0] as usize..w[1] as usize]).is_ok()
    })
}

#[cold]
fn truncated() -> ExecError {
    corrupt("truncated".into())
}

/// Decodes row values of one table into its columns, planned once per
/// table: each value is read by a step chosen when the decoder was made,
/// and nulls are noted and written to the validity bitmaps once per
/// batch instead of a bit per value.
#[derive(Debug)]
pub struct Decoder {
    steps: Vec<Step>,
    /// `(column, row)` of each null appended since the last `finish`.
    nulls: Vec<(u32, u32)>,
}

impl Decoder {
    /// A decoder for `schema`'s rows that appends the `wanted` columns.
    pub fn new(schema: &[Field], wanted: &[bool]) -> Result<Decoder> {
        let steps: Vec<Step> = schema
            .iter()
            .zip(wanted)
            .map(|(f, &keep)| Step::of(f.ty.kind, keep))
            .collect();
        Ok(Decoder {
            steps,
            nulls: Vec::new(),
        })
    }

    /// Forgets the nulls noted since the last `finish`: for columns emptied
    /// after a row failed.
    pub fn restart(&mut self) {
        self.nulls.clear();
    }

    /// Decodes one row value and appends it to `cols` (the table's
    /// columns in order; only the wanted ones are touched). On an error
    /// the columns may hold part of the row: the batch is abandoned.
    /// `finish` must run before the columns are read.
    pub fn row(&mut self, bytes: &[u8], cols: &mut [Column]) -> Result<()> {
        let at = self.base(cols);
        self.decode(bytes, cols, at)
    }

    /// The row number the next row decodes to: every wanted column holds
    /// as many rows as the others.
    fn base(&self, cols: &[Column]) -> u32 {
        let wanted = self.steps.iter().zip(cols);
        let mut wanted = wanted.filter(|(s, _)| !matches!(s, Step::Skip(_) | Step::SkipVar));
        wanted.next().map_or(0, |(_, c)| c.len() as u32)
    }

    #[inline(always)]
    fn decode(&mut self, bytes: &[u8], cols: &mut [Column], at: u32) -> Result<()> {
        let mut r = Reader { rest: bytes };
        let n = usize::from(u16::from_le_bytes(r.array()?));
        if n != self.steps.len() || n > cols.len() {
            return Err(corrupt(format!(
                "{n} columns where the table has {}",
                self.steps.len()
            )));
        }
        let nulls = r.take(n.div_ceil(8))?;
        let cols = &mut cols[..n];
        for i in 0..n {
            let (step, c) = (self.steps[i], &mut cols[i]);
            if nulls[i / 8] >> (i % 8) & 1 == 1 {
                if !matches!(step, Step::Skip(_) | Step::SkipVar) {
                    self.nulls.push((i as u32, at));
                    push_default(&mut c.values)?;
                }
                continue;
            }
            match (step, &mut c.values) {
                (Step::Skip(w), _) => {
                    r.take(w)?;
                }
                (Step::SkipVar, _) => {
                    let len = r.len()?;
                    r.take(len)?;
                }
                (_, Values::Bytes { offsets, data }) => {
                    let len = r.len()?;
                    let v = r.take(len)?;
                    valid_bytes(step, v)?;
                    data.extend_from_slice(v);
                    offsets.push(offset(data.len())?);
                }
                (_, values) => match step.width() {
                    Some(w) => fixed(step, r.take(w)?, values)?,
                    None => return Err(corrupt("a column of another type".into())),
                },
            }
        }
        if !r.rest.is_empty() {
            return Err(corrupt(format!(
                "{} bytes past the last column",
                r.rest.len()
            )));
        }
        Ok(())
    }

    /// Brings the wanted columns' validity up to their length: the rows
    /// appended since the last call are valid unless noted null. A bitmap
    /// is made only for a column that has a null; one already there keeps
    /// its buffer.
    pub fn finish(&mut self, cols: &mut [Column]) {
        for (i, c) in cols.iter_mut().enumerate() {
            if matches!(
                self.steps.get(i),
                None | Some(Step::Skip(_) | Step::SkipVar)
            ) {
                continue;
            }
            let len = c.len();
            if let Some(b) = &mut c.validity {
                b.extend_set(len);
            }
        }
        for &(c, row) in &self.nulls {
            let col = &mut cols[c as usize];
            let len = col.len();
            col.validity
                .get_or_insert_with(|| Bitmap::all_set(len))
                .set(row as usize, false);
        }
        self.nulls.clear();
    }
}

/// Decodes one row value and appends it to `cols`, which hold the table's
/// columns in order (`cols[i]` has `schema[i]`'s type). Only the columns
/// whose `wanted` flag is set are appended to; the rest are skipped. For
/// many rows use a `Decoder`, which plans the table once: this plans (and
/// allocates) on every call.
pub fn decode_into(
    bytes: &[u8],
    schema: &[Field],
    wanted: &[bool],
    cols: &mut [Column],
) -> Result<()> {
    let mut d = Decoder::new(schema, wanted)?;
    let r = d.row(bytes, cols);
    d.finish(cols);
    r
}
