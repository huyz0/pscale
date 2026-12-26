//! The keys rows and index entries are stored under.
//!
//! A key is `db_id u64 | table_id u32 | index_id u32 | columns`, big-endian. A column is a
//! marker byte and its value, or the marker `NULL` alone, which sorts after every value.
//! Comparing two keys of the same columns as bytes compares their values as Postgres's btree
//! does, and no key is a proper prefix of another.
//!
//! Values: integers, dates and timestamps big-endian with the sign bit flipped; `float8` with
//! its sign bit flipped, or all bits if negative, `-0` as `0` and every NaN as the greatest, `float4`
//! alike in four bytes; `timetz` and `interval` the 16-byte numbers they compare by; `oid` and `uuid` their big-endian bytes;
//! `numeric` a class byte, then a decimal exponent and base-100 digits up to a zero byte, so
//! `1.0` and `1.00` are one key; strings their bytes up to a zero byte, which Postgres refuses
//! inside one, `char(n)` without its padding; `bytea` its bytes, a zero inside written `0x00
//! 0xFF`, up to `0x00 0x01`; an array its elements as columns up to a zero byte, then how many
//! dimensions it has, their lengths and their lower bounds; a `jsonb` as the module `jsonb` says;
//! `macaddr` and `macaddr8` the number a column holds, `inet` and `cidr` the bytes, filled up with zeros
//! to 10 of IPv4 and 34 of IPv6; a `"char"` its byte; a `vector` its elements as `float4`s up to four
//! zero bytes. A key therefore decodes to a value *equal* to the
//! one encoded: the row holds the exact one.

mod array;
mod bits;
pub(crate) mod exact;
mod jsonb;
mod net;
mod numbers;
mod numeric;
mod vector;

use std::ops::Bound;

use pscale_exec::ops::KeyEnd;
use pscale_exec::types::{Datum, Interval, TimeTz, TypeKind};
use pscale_exec::{ExecError, Result, SqlState};

/// Bytes before a key's columns.
pub const PREFIX: usize = pscale_txn::INDEX_PREFIX;

/// The longest key; a longer one is refused with `54000`, as Postgres refuses an index row past a
/// third of a page. The storage format takes no longer one (`pscale-sst`).
pub const MAX: usize = 8 << 10;

/// Marks a value; everything after it sorts below [`NULL`].
const VALUE: u8 = 1;
/// Marks a null.
const NULL: u8 = 2;
/// Above every column, so that it follows all keys that begin with what stands before it.
const AFTER: u8 = 0xFF;

/// Writes the prefix of `index` of `table` over `out`; index 0 is the table's rows.
pub fn begin(out: &mut Vec<u8>, db: u64, table: u32, index: u32) {
    out.clear();
    out.extend_from_slice(&db.to_be_bytes());
    out.extend_from_slice(&table.to_be_bytes());
    out.extend_from_slice(&index.to_be_bytes());
}

/// The table that `key` is of.
pub fn table_of(key: &[u8]) -> Option<u32> {
    let id = key.get(8..12)?.try_into().ok()?;
    Some(u32::from_be_bytes(id))
}

/// Appends one column of a row that is written.
pub fn push(out: &mut Vec<u8>, value: &Datum) -> Result<()> {
    let len = match value {
        Datum::Text(s) => s.len(),
        Datum::Bpchar(s) => unpadded(s).len(),
        // A zero byte takes two, and so does the end.
        Datum::Bytea(b) | Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b) => {
            1 + b.len() + b.iter().filter(|x| **x == 0).count()
        }
        Datum::Packed(TypeKind::Vector, b) => b.len() + 4,
        Datum::Array(_) | Datum::Jsonb(_) => return array::push(out, value),
        _ => 0,
    };
    let size = out.len() + 1 + len;
    if len > 0 && size >= MAX {
        return Err(too_long(size));
    }
    append(out, value)
}

#[cold]
fn too_long(size: usize) -> ExecError {
    let message = format!("index row size {size} exceeds the maximum {MAX}");
    ExecError::new(SqlState::ProgramLimitExceeded, message)
}

/// Writes the key of the row whose key columns are `values` after the prefix in `out`; false if
/// it is longer than any key stored, so there is no such row.
pub fn find(out: &mut Vec<u8>, values: &[Datum]) -> Result<bool> {
    values.iter().try_for_each(|v| append(out, v))?;
    Ok(out.len() <= MAX)
}

/// A `char(n)` without its padding, which takes no part in comparisons.
fn unpadded(s: &str) -> &str {
    s.trim_end_matches(' ')
}

/// Appends one column, of a string at most what makes the key longer than any stored one.
fn append(out: &mut Vec<u8>, value: &Datum) -> Result<()> {
    if value.is_null() {
        out.push(NULL);
        return Ok(());
    }
    out.push(VALUE);
    match value {
        Datum::Bool(b) => out.push(u8::from(*b)),
        Datum::Int2(v) => out.extend_from_slice(&(*v ^ i16::MIN).to_be_bytes()),
        Datum::Int4(v) | Datum::Date(v) => out.extend_from_slice(&(*v ^ i32::MIN).to_be_bytes()),
        Datum::Word(TypeKind::Char, v) => out.push(*v as u8),
        Datum::Word(kind, v) if kind.is_oid() => out.extend_from_slice(&(*v as u32).to_be_bytes()),
        Datum::Int8(v)
        | Datum::Time(v)
        | Datum::Timestamp(v)
        | Datum::TimestampTz(v)
        | Datum::Word(_, v) => {
            out.extend_from_slice(&(*v ^ i64::MIN).to_be_bytes());
        }
        Datum::TimeTz(v) => out.extend_from_slice(&v.key().to_be_bytes()),
        Datum::Interval(v) => {
            out.extend_from_slice(&(v.span() ^ i128::MIN).to_be_bytes());
        }
        Datum::Float8(v) => out.extend_from_slice(&float_bits(*v).to_be_bytes()),
        Datum::Numeric(v) => numeric::push(out, *v),
        Datum::Oid(v) => out.extend_from_slice(&v.to_be_bytes()),
        Datum::Float4(v) => out.extend_from_slice(&float4_bits(*v).to_be_bytes()),
        Datum::Uuid(v) => out.extend_from_slice(v),
        Datum::Bytea(b) => push_bytea(out, b),
        Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b) => bits::push(out, b)?,
        Datum::Packed(TypeKind::Vector, b) => vector::push(out, b),
        Datum::Packed(TypeKind::OidVector, b) => numbers::push(out, b)?,
        Datum::Packed(TypeKind::Int2Vector, b) => array::append(out, b)?,
        Datum::Packed(_, b) => net::push(out, b)?,
        Datum::Array(b) => array::append(out, b)?,
        Datum::Jsonb(b) => jsonb::append(out, b)?,
        Datum::Text(_) | Datum::Bpchar(_) => {
            let s = match value {
                Datum::Text(s) => s,
                Datum::Bpchar(s) => unpadded(s),
                _ => "",
            };
            if s.as_bytes().contains(&0) {
                return Err(ExecError::new(
                    SqlState::DataCorrupted,
                    "a string with a zero byte",
                ));
            }
            out.extend_from_slice(&s.as_bytes()[..s.len().min(MAX)]);
            out.push(0);
        }
        _ => return Err(ExecError::unsupported("a key of this type")),
    }
    Ok(())
}

/// Bytes up to `0x00 0x01`, a zero byte inside written as `0x00 0xFF`: the end sorts below every
/// byte, and no value's encoding begins with another's.
fn push_bytea(out: &mut Vec<u8>, b: &[u8]) {
    for &x in &b[..b.len().min(MAX)] {
        out.push(x);
        if x == 0 {
            out.push(0xFF);
        }
    }
    out.extend([0, 1]);
}

fn float4_bits(v: f32) -> u32 {
    const SIGN: u32 = 1 << 31;
    if v.is_nan() {
        return u32::MAX;
    }
    let bits = (v + 0.0).to_bits();
    if bits & SIGN == 0 { bits | SIGN } else { !bits }
}

/// The value that [`float4_bits`] made these bytes of.
fn float4_of(bytes: [u8; 4]) -> f32 {
    match u32::from_be_bytes(bytes) {
        u32::MAX => f32::NAN,
        b if b >> 31 == 1 => f32::from_bits(b & !(1 << 31)),
        b => f32::from_bits(!b),
    }
}

fn float_bits(v: f64) -> u64 {
    const SIGN: u64 = 1 << 63;
    if v.is_nan() {
        return u64::MAX;
    }
    // Adding zero turns -0 into 0.
    let bits = (v + 0.0).to_bits();
    if bits & SIGN == 0 { bits | SIGN } else { !bits }
}

#[cold]
pub(crate) fn corrupt() -> ExecError {
    ExecError::new(SqlState::DataCorrupted, "corrupt key")
}

fn split<const N: usize>(bytes: &[u8]) -> Result<([u8; N], &[u8])> {
    let (a, rest) = bytes.split_first_chunk::<N>().ok_or_else(corrupt)?;
    Ok((*a, rest))
}

/// Splits `bytes` at the first `end`, which goes to neither side.
fn split_at_byte(bytes: &[u8], end: u8) -> Result<(&[u8], &[u8])> {
    let at = bytes.iter().position(|b| *b == end).ok_or_else(corrupt)?;
    Ok((&bytes[..at], &bytes[at + 1..]))
}

/// Takes one column of type `kind` off the front of `bytes`: a value equal to the one encoded,
/// and the bytes after it.
pub fn take(kind: TypeKind, bytes: &[u8]) -> Result<(Datum, &[u8])> {
    let ([marker], rest) = split::<1>(bytes)?;
    match marker {
        NULL => return Ok((Datum::Null, rest)),
        VALUE => {}
        _ => return Err(corrupt()),
    }
    Ok(match kind {
        TypeKind::Bool => {
            let ([b], rest) = split(rest)?;
            (Datum::Bool(b != 0), rest)
        }
        TypeKind::Int2 => {
            let (a, rest) = split(rest)?;
            (Datum::Int2(i16::from_be_bytes(a) ^ i16::MIN), rest)
        }
        TypeKind::Int4 | TypeKind::Date => {
            let (a, rest) = split(rest)?;
            let v = i32::from_be_bytes(a) ^ i32::MIN;
            let d = if kind == TypeKind::Date {
                Datum::Date(v)
            } else {
                Datum::Int4(v)
            };
            (d, rest)
        }
        TypeKind::Int8 | TypeKind::Time | TypeKind::Timestamp | TypeKind::TimestampTz => {
            let (a, rest) = split(rest)?;
            let v = i64::from_be_bytes(a) ^ i64::MIN;
            let d = match kind {
                TypeKind::Time => Datum::Time(v),
                TypeKind::Timestamp => Datum::Timestamp(v),
                TypeKind::TimestampTz => Datum::TimestampTz(v),
                _ => Datum::Int8(v),
            };
            (d, rest)
        }
        TypeKind::TimeTz => {
            let (a, rest) = split(rest)?;
            let v = TimeTz::from_key(u128::from_be_bytes(a));
            (Datum::TimeTz(v), rest)
        }
        TypeKind::Interval => {
            let (a, rest) = split(rest)?;
            let v = Interval::of_span(i128::from_be_bytes(a) ^ i128::MIN);
            (Datum::Interval(v), rest)
        }
        TypeKind::Oid => {
            let (a, rest) = split(rest)?;
            (Datum::Oid(u32::from_be_bytes(a)), rest)
        }
        _ if kind.is_oid() => {
            let (a, rest) = split(rest)?;
            (Datum::Word(kind, u32::from_be_bytes(a).into()), rest)
        }
        TypeKind::Uuid => {
            let (a, rest) = split(rest)?;
            (Datum::Uuid(a), rest)
        }
        TypeKind::Macaddr | TypeKind::Macaddr8 | TypeKind::Money => {
            let (a, rest) = split(rest)?;
            let v = i64::from_be_bytes(a) ^ i64::MIN;
            if kind == TypeKind::Macaddr && v >> 48 != 0 {
                return Err(corrupt());
            }
            (Datum::Word(kind, v), rest)
        }
        TypeKind::Char => {
            let ([c], rest) = split(rest)?;
            (Datum::Word(kind, c.into()), rest)
        }
        TypeKind::Inet | TypeKind::Cidr => net::take(rest, kind)?,
        TypeKind::Bit | TypeKind::Varbit => bits::take(rest, kind)?,
        TypeKind::Vector => vector::take(rest)?,
        TypeKind::OidVector => numbers::take(rest)?,
        TypeKind::Int2Vector => match array::take(TypeKind::Int2, rest)? {
            (Datum::Array(b), rest) => (Datum::Packed(kind, b), rest),
            _ => return Err(corrupt()),
        },
        TypeKind::Bytea => take_bytea(rest)?,
        TypeKind::Jsonb => jsonb::take(rest)?,
        k if let Some(element) = k.element() => array::take(element, rest)?,
        TypeKind::Float4 => {
            let (a, rest) = split(rest)?;
            (Datum::Float4(float4_of(a)), rest)
        }
        TypeKind::Float8 => {
            let (a, rest) = split(rest)?;
            let bits = u64::from_be_bytes(a);
            let v = match bits {
                u64::MAX => f64::NAN,
                b if b >> 63 == 1 => f64::from_bits(b & !(1 << 63)),
                b => f64::from_bits(!b),
            };
            (Datum::Float8(v), rest)
        }
        TypeKind::Numeric => {
            let (v, rest) = numeric::take(rest)?;
            (Datum::Numeric(v), rest)
        }
        TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar | TypeKind::Name => {
            let (s, rest) = split_at_byte(rest, 0)?;
            let s = std::str::from_utf8(s).map_err(|_| corrupt())?;
            let d = match kind {
                TypeKind::Bpchar => Datum::Bpchar(s.into()),
                _ => Datum::Text(s.into()),
            };
            (d, rest)
        }
        _ => return Err(corrupt()),
    })
}

/// What [`push_bytea`] wrote.
fn take_bytea(mut bytes: &[u8]) -> Result<(Datum, &[u8])> {
    let mut out = Vec::new();
    loop {
        let (part, rest) = split_at_byte(bytes, 0)?;
        out.extend_from_slice(part);
        match rest {
            [0xFF, more @ ..] => {
                out.push(0);
                bytes = more;
            }
            [1, rest @ ..] => return Ok((Datum::Bytea(out.into()), rest)),
            _ => return Err(corrupt()),
        }
    }
}

/// A range of keys.
pub type KeyRange = (Bound<Vec<u8>>, Bound<Vec<u8>>);

/// Every key that begins with `prefix`: a table's rows, an index's entries.
pub fn all(prefix: &[u8]) -> KeyRange {
    let (mut start, mut end) = (Vec::new(), Vec::new());
    all_into(prefix, &mut start, &mut end);
    (Bound::Included(start), Bound::Excluded(end))
}

/// [`all`] as its first key and the first after it, in buffers used before.
pub fn all_into(prefix: &[u8], start: &mut Vec<u8>, end: &mut Vec<u8>) {
    for to in [&mut *start, &mut *end] {
        to.clear();
        to.reserve(prefix.len() + 1);
        to.extend_from_slice(prefix);
    }
    pass_mark(start);
    end.push(AFTER);
}

/// The key of a prefix alone is the mark that its rows or entries are over (decision OQ-101), and none
/// of them.
fn pass_mark(start: &mut Vec<u8>) {
    if start.len() == PREFIX {
        start.push(0);
    }
}

/// The keys under `prefix` between `lo` and `hi`: ends that share all their values but, at most,
/// a last one each, which is what an index can answer. A null in that last column is outside
/// the range, as `NULL < x` is not true.
pub fn range(prefix: &[u8], lo: Option<KeyEnd<'_>>, hi: Option<KeyEnd<'_>>) -> Result<KeyRange> {
    let l = lo.map_or(&[][..], |e| e.values);
    let h = hi.map_or(&[][..], |e| e.values);
    let encode = |values: &[Datum]| -> Result<Vec<u8>> {
        let mut k = Vec::with_capacity(prefix.len() + 16 * values.len());
        k.extend_from_slice(prefix);
        values.iter().try_for_each(|v| append(&mut k, v))?;
        Ok(k)
    };
    let shared = l.len().max(h.len()).saturating_sub(1);
    let same = match (l.get(..shared), h.get(..shared)) {
        (Some(l), Some(h)) => encode(l)? == encode(h)?,
        _ => false,
    };
    // An exclusive end that only repeats the other's shared values is no test an index scan has.
    let open_prefix = |a: &[Datum], end: Option<KeyEnd<'_>>, b: &[Datum]| {
        !a.is_empty() && a.len() < b.len() && end.is_some_and(|e| !e.inclusive)
    };
    if !same || open_prefix(l, lo, h) || open_prefix(h, hi, l) {
        return Err(ExecError::unsupported("a range over several columns"));
    }
    let start = match lo {
        None => {
            let mut k = prefix.to_vec();
            pass_mark(&mut k);
            Bound::Included(k)
        }
        Some(e) => {
            let mut k = encode(e.values)?;
            if !e.inclusive {
                k.push(AFTER);
            }
            if k.len() > MAX {
                k.truncate(MAX);
                Bound::Excluded(k)
            } else {
                Bound::Included(k)
            }
        }
    };
    let mut end = if h.len() < l.len() {
        // Only `lo` tests the last column: its nulls, which sort last, are cut off.
        let mut k = encode(h)?;
        k.push(NULL);
        k
    } else {
        let mut k = encode(h)?;
        if hi.is_none_or(|e| e.inclusive) {
            k.push(AFTER);
        }
        k
    };
    // No stored key is longer than `MAX`, so none is between an end and its first `MAX` bytes.
    let end = if end.len() > MAX {
        end.truncate(MAX);
        Bound::Included(end)
    } else {
        Bound::Excluded(end)
    };
    Ok((start, end))
}
