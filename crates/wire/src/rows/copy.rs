//! The rows of `COPY TO` straight from column batches (`copyto.c`): each a `CopyData`, in
//! Postgres's text format, in CSV, or in binary, where it is what a `DataRow` holds.

use pscale_float::{FLOAT_LEN, float8_out};

use super::{Batch, Column, Cursor, HEX, Values, bit, estimate, signed, value};
use crate::engine::Format;

/// How rows are written.
#[derive(Clone, Copy, Debug)]
pub enum CopyStyle<'a> {
    /// Postgres's own text format.
    Text {
        /// What stands between two values.
        delimiter: u8,
        /// What stands for a null.
        null: &'a [u8],
    },
    /// CSV.
    Csv(CsvStyle<'a>),
    /// Binary.
    Binary {
        /// What stands before the first row, in one message with it.
        before: &'a [u8],
    },
}

/// How CSV is written.
#[derive(Clone, Copy, Debug)]
pub struct CsvStyle<'a> {
    /// What stands between two values.
    pub delimiter: u8,
    /// What stands for a null.
    pub null: &'a [u8],
    /// What a value stands in if it has to.
    pub quote: u8,
    /// What stands before a quote, or before itself, in quotes.
    pub escape: u8,
    /// Whether each column's values always stand in quotes; none do if it is empty.
    pub quoted: &'a [bool],
}

/// The bytes of numbers, booleans and `bytea` as text.
const PLAIN: &[u8] = b"0123456789abcdefxInityNt+-.";

/// Whether numbers need no look at what is in them.
fn is_plain(style: &CopyStyle<'_>) -> bool {
    match style {
        CopyStyle::Text { delimiter, .. } => !PLAIN.contains(delimiter),
        CopyStyle::Csv(s) => {
            !PLAIN.contains(&s.delimiter) && !PLAIN.contains(&s.quote) && s.null.is_empty()
        }
        CopyStyle::Binary { .. } => true,
    }
}

/// The first place in `s` with a byte that `stops`, looked for some bytes at a time.
#[inline(always)]
fn first(s: &[u8], stops: impl Fn(u8) -> bool) -> Option<usize> {
    let mut chunks = s.chunks_exact(16);
    let mut at = 0;
    for c in &mut chunks {
        if c.iter().fold(false, |any, b| any | stops(*b)) {
            break;
        }
        at += 16;
    }
    s[at..].iter().position(|b| stops(*b)).map(|i| at + i)
}

/// `CopyAttributeOutText`.
#[inline]
fn escaped(out: &mut Cursor<'_>, mut s: &[u8], delimiter: u8) {
    let stops = |b: u8| (b < 0x20) | (b == b'\\') | (b == delimiter);
    while let Some(at) = first(s, stops) {
        out.put(&s[..at]);
        let letter = match s[at] {
            0x08 => b'b',
            0x0c => b'f',
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            0x0b => b'v',
            c => c,
        };
        if letter >= 0x20 || letter == delimiter {
            out.byte(b'\\');
        }
        out.byte(letter);
        s = &s[at + 1..];
    }
    out.put(s);
}

/// `CopyAttributeOutCSV`: the value is the `only` one of its row, or not.
#[inline]
fn quoted(out: &mut Cursor<'_>, mut s: &[u8], style: &CsvStyle<'_>, always: bool, only: bool) {
    let (delimiter, quote, escape) = (style.delimiter, style.quote, style.escape);
    let ends = |b: u8| (b == delimiter) | (b == quote) | (b == b'\n') | (b == b'\r');
    let has_to = always || s == style.null || only && s == b"\\." || first(s, ends).is_some();
    if !has_to {
        return out.put(s);
    }
    out.byte(quote);
    while let Some(at) = first(s, |b| (b == quote) | (b == escape)) {
        out.put(&s[..at]);
        out.put(&[escape, s[at]]);
        s = &s[at + 1..];
    }
    out.put(s);
    out.byte(quote);
}

/// Writes the value of `row`, which is not null, as text: `room` is for one that is made here.
#[inline]
fn text<'v>(col: &Column<'v>, row: usize, room: &'v mut Room) -> &'v [u8] {
    let int = |v: i64, room: &'v mut Room| {
        let at = signed(v, &mut room.int);
        &room.int[at..]
    };
    match col.values {
        Values::Int32(v) => int(i64::from(v[row]), room),
        Values::Int64(v) => int(v[row], room),
        Values::Int16(v) => int(i64::from(v[row]), room),
        Values::Bool(v) => match bit(v, row) {
            true => b"t",
            false => b"f",
        },
        Values::Float64(v) => float8_out(v[row], &mut room.float),
        Values::Text { offsets, data } => &data[offsets[row] as usize..offsets[row + 1] as usize],
        Values::Bytea { offsets, data } => {
            let s = &data[offsets[row] as usize..offsets[row + 1] as usize];
            room.bytes.clear();
            room.bytes.extend_from_slice(b"\\x");
            let hex = |b: &u8| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]];
            room.bytes.extend(s.iter().flat_map(hex));
            &room.bytes
        }
    }
}

/// Room for one value's text.
struct Room {
    int: [u8; 21],
    float: [u8; FLOAT_LEN],
    bytes: Vec<u8>,
}

/// Appends one `CopyData` per row of `batch` to `out`; returns the rows written.
pub fn encode(out: &mut Vec<u8>, batch: &Batch<'_>, style: &CopyStyle<'_>) -> usize {
    let start = out.len();
    let (null, delimiter, mut before) = match style {
        CopyStyle::Text { null, delimiter } => (*null, *delimiter, &[][..]),
        CopyStyle::Csv(s) => (s.null, s.delimiter, &[][..]),
        CopyStyle::Binary { before } => (&[][..], 0, *before),
    };
    // Twice what the values are, if each byte is escaped, with quotes and a delimiter; or the nulls.
    let most = 2 * estimate(batch) + batch.len() * batch.columns.len() * null.len() + before.len();
    out.resize(start + most, 0);
    let mut w = Cursor {
        buf: &mut out[start..],
        pos: 0,
    };
    let plain = is_plain(style);
    let only = batch.columns.len() == 1;
    let count = (batch.columns.len() as i16).to_be_bytes();
    let mut room = Room {
        int: [0; 21],
        float: [0; FLOAT_LEN],
        bytes: Vec::new(),
    };
    let mut row = |r: usize| {
        w.byte(b'd');
        let at = w.pos;
        w.put(&[0; 4]);
        if let CopyStyle::Binary { .. } = style {
            w.put(std::mem::take(&mut before));
            w.put(&count);
            for c in batch.columns {
                value(&mut w, c, r, Format::Binary);
            }
        } else {
            for (i, c) in batch.columns.iter().enumerate() {
                if i > 0 {
                    w.byte(delimiter);
                }
                if c.validity.is_some_and(|valid| !bit(valid, r)) {
                    w.put(null);
                    continue;
                }
                let s = text(c, r, &mut room);
                match style {
                    CopyStyle::Csv(csv) => {
                        let always = csv.quoted.get(i) == Some(&true);
                        match plain && !always && !matches!(c.values, Values::Text { .. }) {
                            true => w.put(s),
                            false => quoted(&mut w, s, csv, always, only),
                        }
                    }
                    _ => match c.values {
                        Values::Text { .. } | Values::Bytea { .. } => {
                            escaped(&mut w, s, delimiter);
                        }
                        _ if plain => w.put(s),
                        _ => escaped(&mut w, s, delimiter),
                    },
                }
            }
            w.byte(b'\n');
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
