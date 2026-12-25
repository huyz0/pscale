//! `DataRow` encoding straight from column batches (OQ-51).
//!
//! A batch is the executor's Arrow-shaped layout: fixed-width values with an
//! LSB-first validity bitmap (1 = valid), variable-length values as `n + 1`
//! u32 offsets into one byte buffer, booleans bit-packed, and an optional
//! selection vector of row indices. Encoding is row-major because `DataRow`
//! is, but it never builds a row: each value goes from its column to the
//! output buffer once. Text output matches Postgres 17's output functions for
//! these types (`int2out`, `int4out`, `int8out`, `boolout`, `textout`,
//! `byteaout` with `bytea_output = hex`, `float8out` with
//! `extra_float_digits = 1`); binary output matches their `*send` functions.

pub mod copy;

use crate::engine::Format;
use pscale_float::{FLOAT_LEN, float8_out};

/// One column's values.
#[derive(Clone, Copy, Debug)]
pub enum Values<'a> {
    /// `bool`, bit-packed LSB-first.
    Bool(&'a [u8]),
    /// `int2`.
    Int16(&'a [i16]),
    /// `int4`.
    Int32(&'a [i32]),
    /// `int8`.
    Int64(&'a [i64]),
    /// `float8`.
    Float64(&'a [f64]),
    /// `text`, `varchar` and anything the engine has already formatted as text.
    Text {
        /// `n + 1` offsets into `data`.
        offsets: &'a [u32],
        /// The bytes.
        data: &'a [u8],
    },
    /// `bytea`.
    Bytea {
        /// `n + 1` offsets into `data`.
        offsets: &'a [u32],
        /// The bytes.
        data: &'a [u8],
    },
}

/// One column: values and, when any may be NULL, a validity bitmap.
#[derive(Clone, Copy, Debug)]
pub struct Column<'a> {
    /// The values; a NULL row's slot holds anything.
    pub values: Values<'a>,
    /// Bit `i` set when row `i` is not NULL; `None` when none is NULL.
    pub validity: Option<&'a [u8]>,
}

/// Rows as columns.
#[derive(Clone, Copy, Debug)]
pub struct Batch<'a> {
    /// The columns, each at least `rows` long.
    pub columns: &'a [Column<'a>],
    /// Rows in each column.
    pub rows: usize,
    /// When present, the rows to send, in this order; otherwise `0..rows`.
    pub selection: Option<&'a [u32]>,
}

impl Batch<'_> {
    /// Rows this batch sends.
    pub fn len(&self) -> usize {
        self.selection.map_or(self.rows, <[u32]>::len)
    }

    /// True when it sends no row.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[inline]
fn bit(bits: &[u8], i: usize) -> bool {
    bits[i >> 3] & (1 << (i & 7)) != 0
}

static DIGIT_PAIRS: &[u8; 200] = b"0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

/// Writes `n` in decimal into the tail of `buf`, returning where it starts.
#[inline]
pub(crate) fn digits(mut n: u64, buf: &mut [u8; 20]) -> usize {
    let mut i = 20;
    while n >= 100 {
        let pair = (n % 100) as usize * 2;
        n /= 100;
        i -= 2;
        buf[i..i + 2].copy_from_slice(&DIGIT_PAIRS[pair..pair + 2]);
    }
    if n >= 10 {
        let pair = n as usize * 2;
        i -= 2;
        buf[i..i + 2].copy_from_slice(&DIGIT_PAIRS[pair..pair + 2]);
    } else {
        i -= 1;
        buf[i] = b'0' + n as u8;
    }
    i
}

/// Appends `n` in decimal.
pub fn write_u64(out: &mut Vec<u8>, n: u64) {
    let mut buf = [0u8; 20];
    let at = digits(n, &mut buf);
    out.extend_from_slice(&buf[at..]);
}

/// A write cursor over output already sized by [`estimate`]: each write is a
/// bounds-checked copy, with no capacity check or length update per value.
struct Cursor<'b> {
    buf: &'b mut [u8],
    pos: usize,
}

impl Cursor<'_> {
    #[inline(always)]
    fn put(&mut self, bytes: &[u8]) {
        self.buf[self.pos..self.pos + bytes.len()].copy_from_slice(bytes);
        self.pos += bytes.len();
    }

    #[inline(always)]
    fn byte(&mut self, b: u8) {
        self.buf[self.pos] = b;
        self.pos += 1;
    }

    #[inline(always)]
    fn len(&mut self, n: usize) {
        self.put(&(n as u32).to_be_bytes());
    }
}

/// Writes a signed decimal into the tail of `buf`, as `int2out`, `int4out` and `int8out` write it,
/// returning where it starts.
#[inline]
fn signed(v: i64, buf: &mut [u8; 21]) -> usize {
    let mut at = 1 + digits(
        v.unsigned_abs(),
        (&mut buf[1..])
            .try_into()
            .unwrap_or_else(|_| unreachable!()),
    );
    if v < 0 {
        at -= 1;
        buf[at] = b'-';
    }
    at
}

/// Writes a length-prefixed signed decimal.
#[inline]
fn text_i64(out: &mut Cursor<'_>, v: i64) {
    let mut buf = [0u8; 21];
    let at = signed(v, &mut buf);
    out.len(21 - at);
    out.put(&buf[at..]);
}

static HEX: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn value(out: &mut Cursor<'_>, col: &Column<'_>, row: usize, format: Format) {
    if let Some(valid) = col.validity
        && !bit(valid, row)
    {
        out.put(&(-1i32).to_be_bytes());
        return;
    }
    match (col.values, format) {
        (Values::Int32(v), Format::Text) => text_i64(out, i64::from(v[row])),
        (Values::Int64(v), Format::Text) => text_i64(out, v[row]),
        (Values::Int16(v), Format::Text) => text_i64(out, i64::from(v[row])),
        (Values::Int32(v), Format::Binary) => {
            out.len(4);
            out.put(&v[row].to_be_bytes());
        }
        (Values::Int64(v), Format::Binary) => {
            out.len(8);
            out.put(&v[row].to_be_bytes());
        }
        (Values::Int16(v), Format::Binary) => {
            out.len(2);
            out.put(&v[row].to_be_bytes());
        }
        (Values::Bool(v), f) => {
            let b = bit(v, row);
            out.len(1);
            out.byte(match (f, b) {
                (Format::Text, true) => b't',
                (Format::Text, false) => b'f',
                (Format::Binary, b) => u8::from(b),
            });
        }
        (Values::Float64(v), Format::Text) => {
            let mut buf = [0u8; FLOAT_LEN];
            let text = float8_out(v[row], &mut buf);
            out.len(text.len());
            out.put(text);
        }
        (Values::Float64(v), Format::Binary) => {
            out.len(8);
            out.put(&v[row].to_bits().to_be_bytes());
        }
        (Values::Text { offsets, data } | Values::Bytea { offsets, data }, Format::Binary)
        | (Values::Text { offsets, data }, Format::Text) => {
            let s = &data[offsets[row] as usize..offsets[row + 1] as usize];
            out.len(s.len());
            out.put(s);
        }
        (Values::Bytea { offsets, data }, Format::Text) => {
            let s = &data[offsets[row] as usize..offsets[row + 1] as usize];
            out.len(2 + 2 * s.len());
            out.put(b"\\x");
            for &b in s {
                out.put(&[HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]]);
            }
        }
    }
}

/// Bytes of variable-length values the rows sent hold, counting a row each time it is selected.
fn var_bytes(offsets: &[u32], batch: &Batch<'_>) -> usize {
    let width = |r: usize| (offsets[r + 1] - offsets[r]) as usize;
    match batch.selection {
        Some(sel) => sel.iter().map(|&r| width(r as usize)).sum(),
        None => (offsets[batch.rows] - offsets[0]) as usize,
    }
}

/// An upper bound on the bytes one batch encodes to, in either format.
fn estimate(batch: &Batch<'_>) -> usize {
    let n = batch.len();
    let mut per_row = 7usize;
    let mut extra = 0usize;
    for c in batch.columns {
        per_row += 4 + match c.values {
            Values::Bool(_) => 1,
            Values::Int16(_) => 6,
            Values::Int32(_) => 11,
            Values::Int64(_) => 20,
            Values::Float64(_) => FLOAT_LEN,
            Values::Text { offsets, .. } => {
                extra += var_bytes(offsets, batch);
                0
            }
            Values::Bytea { offsets, .. } => {
                extra += 2 * var_bytes(offsets, batch) + 2 * n;
                0
            }
        };
    }
    n * per_row + extra
}

/// Appends one `DataRow` per row of `batch` to `out`, each column in the
/// format [`Format::pick`] gives it; returns the rows written.
pub fn encode(out: &mut Vec<u8>, batch: &Batch<'_>, formats: &[Format]) -> usize {
    let start = out.len();
    // Sized once to the bound, written through a cursor, cut to what was written.
    out.resize(start + estimate(batch), 0);
    let mut w = Cursor {
        buf: &mut out[start..],
        pos: 0,
    };
    let ncols = (batch.columns.len() as i16).to_be_bytes();
    let mut row = |r: usize| {
        w.byte(b'D');
        let at = w.pos;
        w.put(&[0, 0, 0, 0, ncols[0], ncols[1]]);
        for (i, c) in batch.columns.iter().enumerate() {
            value(&mut w, c, r, Format::pick(formats, i));
        }
        let len = (w.pos - at) as u32;
        w.buf[at..at + 4].copy_from_slice(&len.to_be_bytes());
    };
    match batch.selection {
        Some(sel) => sel.iter().for_each(|&r| row(r as usize)),
        None => (0..batch.rows).for_each(&mut row),
    }
    let end = start + w.pos;
    out.truncate(end);
    batch.len()
}

#[cfg(test)]
mod tests;
