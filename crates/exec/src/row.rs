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
//! column (`scalar::mac`).
//! Decoding appends straight into column buffers: no value is built on the
//! heap per row, and a short or malformed value is `XX001`, never a panic.

use crate::batch::{Bitmap, Column, Values, offset, push_default};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::bits::Bits;
use crate::scalar::net::Net;
use crate::types::array::ArrayRef;
use crate::types::jsonb::JsonbRef;
use crate::types::packed::{self, le};
use crate::types::{Datum, Field, TypeKind};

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

#[cold]
fn truncated() -> ExecError {
    corrupt("truncated".into())
}

/// How one column of a row value is read: skipped (fixed width or
/// length-prefixed), or appended to its column as one of the layouts.
#[derive(Clone, Copy, Debug)]
enum Step {
    Skip(usize),
    SkipVar,
    Bool,
    I16,
    I32,
    I64,
    F64,
    Numeric,
    F32,
    Oid,
    Uuid,
    TimeTz,
    Interval,
    /// UTF-8, checked.
    Bytes,
    /// Any bytes.
    Bytea,
    /// A `jsonb` document, checked.
    Jsonb,
    /// An `inet`, a `cidr`, a `bit` or a `bit varying`, checked.
    Packed(TypeKind),
    /// A `macaddr`, checked.
    Mac,
    /// An array of elements of this kind, checked.
    Array(TypeKind),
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
    /// The leading fixed-width columns (at most 8, before the first
    /// string), read at offsets looked up by their null bitmap byte rather
    /// than found by walking the row.
    prefix: Prefix,
}

/// The fixed-width columns a row value starts with: at most 8, so their
/// nulls are one bitmap byte, and each of the 256 bytes has its offsets.
#[derive(Debug, Default)]
struct Prefix {
    /// How many columns.
    cols: usize,
    /// `(column, step)` of each wanted one.
    wanted: Vec<(usize, Step)>,
    /// For each null byte (the prefix's bits), each wanted column's
    /// offset, then the prefix's length: `wanted.len() + 1` entries.
    offsets: Vec<u32>,
}

/// The width of a fixed-width step, `None` for a string.
fn width(step: Step) -> Option<usize> {
    Some(match step {
        Step::Skip(w) => w,
        Step::Bool => 1,
        Step::I16 => 2,
        Step::I32 | Step::F32 | Step::Oid => 4,
        Step::I64 | Step::Mac | Step::F64 => 8,
        Step::TimeTz => 12,
        Step::Uuid | Step::Interval => 16,
        Step::Numeric => 18,
        Step::SkipVar
        | Step::Bytes
        | Step::Bytea
        | Step::Jsonb
        | Step::Packed(_)
        | Step::Array(_) => {
            return None;
        }
    })
}

impl Decoder {
    /// A decoder for `schema`'s rows that appends the `wanted` columns.
    pub fn new(schema: &[Field], wanted: &[bool]) -> Result<Decoder> {
        let steps = schema
            .iter()
            .zip(wanted)
            .map(|(f, &keep)| {
                let kind = f.ty.kind;
                if !keep {
                    return Ok(packed::width(kind).map_or(Step::SkipVar, Step::Skip));
                }
                Ok(match kind {
                    TypeKind::Bool => Step::Bool,
                    TypeKind::Int2 => Step::I16,
                    TypeKind::Int4 | TypeKind::Date => Step::I32,
                    TypeKind::Int8
                    | TypeKind::Time
                    | TypeKind::Macaddr8
                    | TypeKind::Timestamp
                    | TypeKind::TimestampTz => Step::I64,
                    TypeKind::Float4 => Step::F32,
                    TypeKind::Float8 => Step::F64,
                    TypeKind::Oid => Step::Oid,
                    TypeKind::Uuid => Step::Uuid,
                    TypeKind::TimeTz => Step::TimeTz,
                    TypeKind::Interval => Step::Interval,
                    TypeKind::Numeric => Step::Numeric,
                    TypeKind::Bytea => Step::Bytea,
                    TypeKind::Jsonb => Step::Jsonb,
                    TypeKind::Inet | TypeKind::Cidr | TypeKind::Bit | TypeKind::Varbit => {
                        Step::Packed(kind)
                    }
                    TypeKind::Macaddr => Step::Mac,
                    TypeKind::Array(_) => Step::Array(kind.element().unwrap_or(kind)),
                    _ => Step::Bytes,
                })
            })
            .collect::<Result<Vec<Step>>>()?;
        let widths: Vec<usize> = steps.iter().take(8).map_while(|&s| width(s)).collect();
        let mut prefix = Prefix {
            cols: widths.len(),
            ..Prefix::default()
        };
        for (i, &step) in steps.iter().enumerate().take(prefix.cols) {
            if !matches!(step, Step::Skip(_)) {
                prefix.wanted.push((i, step));
            }
        }
        if prefix.cols > 0 {
            let per = prefix.wanted.len() + 1;
            prefix.offsets.reserve_exact(256 * per);
            for mask in 0..256usize {
                let mut at = 0;
                let mut wanted = prefix.wanted.iter().map(|&(i, _)| i).peekable();
                for (i, &w) in widths.iter().enumerate() {
                    if wanted.next_if_eq(&i).is_some() {
                        prefix.offsets.push(at as u32);
                    }
                    if mask >> i & 1 == 0 {
                        at += w;
                    }
                }
                prefix.offsets.push(at as u32);
            }
        }
        Ok(Decoder {
            steps,
            nulls: Vec::new(),
            prefix,
        })
    }

    /// Forgets the nulls noted since the last `finish`: for columns emptied
    /// after a row failed.
    pub fn restart(&mut self) {
        self.nulls.clear();
    }

    /// Decodes up to `max` rows from `cursor` into `cols`; returns how many,
    /// and whether the cursor is at its end. On an error the batch is
    /// abandoned, as with `row`.
    pub fn rows(
        &mut self,
        cursor: &mut dyn crate::ops::RowCursor,
        cols: &mut [Column],
        max: usize,
    ) -> Result<(usize, bool)> {
        let base = self.base(cols);
        for n in 0..max {
            match cursor.next_row()? {
                Some(row) => self.decode(row, cols, base + n as u32)?,
                None => return Ok((n, true)),
            }
        }
        Ok((max, false))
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
        let mut start = 0;
        if self.prefix.cols > 0 {
            let mask = usize::from(nulls[0]) & ((1 << self.prefix.cols) - 1);
            let per = self.prefix.wanted.len() + 1;
            let offsets = &self.prefix.offsets[mask * per..(mask + 1) * per];
            let body = r.take(offsets[per - 1] as usize)?;
            for (&(i, step), &off) in self.prefix.wanted.iter().zip(offsets) {
                let c = &mut cols[i];
                if mask >> i & 1 == 1 {
                    self.nulls.push((i as u32, at));
                    push_default(&mut c.values)?;
                } else {
                    fixed(step, &body[off as usize..], &mut c.values)?;
                }
            }
            start = self.prefix.cols;
        }
        let cols = &mut cols[..n];
        for i in start..n {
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
                (Step::Bytes, Values::Bytes { offsets, data }) => {
                    let len = r.len()?;
                    let v = r.take(len)?;
                    // ASCII, checked a word at a time inline, is UTF-8.
                    if !v.is_ascii() && std::str::from_utf8(v).is_err() {
                        return Err(corrupt("a string that is not UTF-8".into()));
                    }
                    data.extend_from_slice(v);
                    offsets.push(offset(data.len())?);
                }
                (Step::Bytea, Values::Bytes { offsets, data }) => {
                    let len = r.len()?;
                    data.extend_from_slice(r.take(len)?);
                    offsets.push(offset(data.len())?);
                }
                (Step::Jsonb, Values::Bytes { offsets, data }) => {
                    let len = r.len()?;
                    let v = r.take(len)?;
                    if JsonbRef::checked(v).is_none() {
                        return Err(corrupt("a malformed jsonb document".into()));
                    }
                    data.extend_from_slice(v);
                    offsets.push(offset(data.len())?);
                }
                (Step::Packed(kind), Values::Bytes { offsets, data }) => {
                    let len = r.len()?;
                    let v = r.take(len)?;
                    let whole = match kind {
                        TypeKind::Bit | TypeKind::Varbit => Bits::checked(v).is_some(),
                        _ => Net::checked(v, kind).is_some(),
                    };
                    if !whole {
                        return Err(corrupt(format!("a malformed {}", kind.name())));
                    }
                    data.extend_from_slice(v);
                    offsets.push(offset(data.len())?);
                }
                (Step::Array(element), Values::Bytes { offsets, data }) => {
                    let len = r.len()?;
                    let v = r.take(len)?;
                    if ArrayRef::checked(v, element).is_none() {
                        return Err(corrupt("a malformed array".into()));
                    }
                    data.extend_from_slice(v);
                    offsets.push(offset(data.len())?);
                }
                (_, values) => match width(step) {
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

/// Appends the fixed-width value at the start of `v` (at least as long as
/// the step's width) to `out`.
#[inline(always)]
fn fixed(step: Step, v: &[u8], out: &mut Values) -> Result<()> {
    match (step, out) {
        (Step::Bool, Values::Bool(out)) => {
            if v[0] > 1 {
                return Err(corrupt("a boolean byte past 1".into()));
            }
            out.push(v[0]);
        }
        (Step::I16, Values::I16(out)) => out.push(i16::from_le_bytes(le(v))),
        (Step::I32, Values::I32(out)) => out.push(i32::from_le_bytes(le(v))),
        (Step::I64, Values::I64(out)) => out.push(i64::from_le_bytes(le(v))),
        (Step::Mac, Values::I64(out)) => {
            if v[6..8] != [0, 0] {
                return Err(corrupt("a network address past 48 bits".into()));
            }
            out.push(i64::from_le_bytes(le(v)));
        }
        (Step::F64, Values::F64(out)) => out.push(f64::from_le_bytes(le(v))),
        (Step::F32, Values::F32(out)) => out.push(f32::from_le_bytes(le(v))),
        (Step::Oid, Values::I64(out)) => out.push(i64::from(u32::from_le_bytes(le(v)))),
        (Step::Uuid, Values::U128(out)) => out.push(u128::from_be_bytes(le(v))),
        (Step::TimeTz, Values::U128(out)) => {
            out.push(packed::timetz(v).key());
        }
        (Step::Interval, Values::Interval(out)) => out.push(packed::interval(v)),
        (Step::Numeric, Values::Numeric(out)) => out.push(packed::numeric(v)),
        _ => return Err(corrupt("a column of another type".into())),
    }
    Ok(())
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
