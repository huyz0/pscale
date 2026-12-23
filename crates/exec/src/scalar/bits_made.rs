//! `bit` and `bit varying` values made from others, or from numbers.

use super::bits::{Bits, LONGEST, at, mask, too_long};
use crate::error::{ExecError, Result, SqlState};

/// Bytes read from any bit of others on.
#[derive(Clone, Copy)]
pub(super) struct Shifted<'a> {
    data: &'a [u8],
    by: u32,
}

impl<'a> Shifted<'a> {
    pub(super) fn new(data: &'a [u8], from: usize) -> Shifted<'a> {
        Shifted {
            data: data.get(from / 8..).unwrap_or_default(),
            by: (from % 8) as u32,
        }
    }

    /// Byte `i`, zeros past the end.
    #[inline]
    pub(super) fn byte(self, i: usize) -> u8 {
        let b = |i: usize| u32::from(self.data.get(i).copied().unwrap_or(0));
        (((b(i) << 8 | b(i + 1)) << self.by) >> 8) as u8
    }

    /// Appends the first `n` bytes.
    fn append(self, n: usize, out: &mut Vec<u8>) {
        if self.by == 0 {
            let whole = n.min(self.data.len());
            out.extend_from_slice(&self.data[..whole]);
            out.resize(out.len() + n - whole, 0);
            return;
        }
        // Those that have a byte behind them.
        let inner = n.min(self.data.len().saturating_sub(1));
        let (left, right) = (self.by, 8 - self.by);
        let pairs = self.data.iter().zip(self.data.get(1..).unwrap_or_default());
        out.extend(pairs.take(inner).map(|(a, b)| a << left | b >> right));
        out.extend((inner..n).map(|i| self.byte(i)));
    }
}

/// Writes a value from pieces of others.
pub struct Writer<'a> {
    out: &'a mut Vec<u8>,
    /// How many bits of the last byte are not written yet.
    free: u8,
}

/// The bytes that `bits` bits take, with the one behind them.
pub fn size(bits: usize) -> usize {
    bits.div_ceil(8) + 1
}

impl<'a> Writer<'a> {
    /// One that appends to `out`.
    #[inline]
    pub fn new(out: &'a mut Vec<u8>) -> Writer<'a> {
        Writer { out, free: 0 }
    }

    /// Appends `n` bits of `data` from bit `from` on, zeros for those it lacks.
    pub fn bits(&mut self, data: &[u8], from: usize, n: usize) {
        if n == 0 {
            return;
        }
        let mut done = 0;
        if self.free > 0 {
            let shifted = Shifted::new(data, from).byte(0) & keep(n);
            if let Some(last) = self.out.last_mut() {
                *last |= shifted >> (8 - self.free);
            }
            done = usize::from(self.free);
            if n <= done {
                self.free = (done - n) as u8;
                return;
            }
        }
        let n = n - done;
        Shifted::new(data, from + done).append(n.div_ceil(8), self.out);
        self.free = ((8 - n % 8) % 8) as u8;
        if let Some(last) = self.out.last_mut() {
            *last &= mask(self.free);
        }
    }

    /// Appends all bits of `v`.
    pub fn all(&mut self, v: Bits<'_>) {
        self.bits(v.data, 0, v.len());
    }

    /// Appends `n` bits that are all `set` or none.
    pub fn same(&mut self, set: bool, n: usize) {
        if !set {
            return self.bits(&[], 0, n);
        }
        let mut left = n;
        while left > 0 {
            let some = left.min(64);
            self.bits(&[0xFF; 8], 0, some);
            left -= some;
        }
    }

    /// Ends the value.
    #[inline]
    pub fn end(self) {
        self.out.push(self.free);
    }
}

/// The first `n` bits of a byte.
fn keep(n: usize) -> u8 {
    if n < 8 { mask(8 - n as u8) } else { 0xFF }
}

#[cold]
fn negative() -> ExecError {
    ExecError::new(
        SqlState::SubstringError,
        "negative substring length not allowed",
    )
}

/// The first bit and the number of bits of `bitsubstring`; `None` for `len` is all there are.
pub fn range(v: Bits<'_>, start: i32, len: Option<i32>) -> Result<(usize, usize)> {
    let all = v.len() as i64;
    let end = match len {
        None => all + 1,
        Some(n) if n < 0 => return Err(negative()),
        Some(n) => (i64::from(start) + i64::from(n)).min(all + 1),
    };
    let from = i64::from(start).max(1);
    if from > all || end <= from {
        return Ok((0, 0));
    }
    Ok(((from - 1) as usize, (end - from) as usize))
}

/// The most bytes that `a` and `b` one after the other take, or the error of `bit_catenate`.
pub fn joined(a: usize, b: usize) -> Result<usize> {
    if a + b > LONGEST {
        return Err(too_long());
    }
    Ok(size(a + b))
}

/// The pieces of `bit_overlay`: how much of the value stands before, and from where on after.
pub fn overlay(v: Bits<'_>, start: i32, len: i32) -> Result<(usize, (usize, usize))> {
    if start <= 0 {
        return Err(negative());
    }
    let Some(after) = start.checked_add(len) else {
        return Err(ExecError::new(
            SqlState::NumericValueOutOfRange,
            "integer out of range",
        ));
    };
    let (_, before) = range(v, 1, Some(start - 1))?;
    Ok((before, range(v, after, None)?))
}

/// `bitshiftleft`, or `bitshiftright` for a negative `by`.
pub fn shift(v: Bits<'_>, by: i64, out: &mut Vec<u8>) {
    let n = v.len();
    let gone = usize::try_from(by.unsigned_abs()).map_or(n, |by| by.min(n));
    let mut w = Writer::new(out);
    if by >= 0 {
        w.bits(v.data, gone, n - gone);
        w.same(false, gone);
    } else {
        w.same(false, gone);
        w.bits(v.data, 0, n - gone);
    }
    w.end();
}

/// `bit(value, length, explicit)`: a value of another length is refused, or cut or filled up.
pub fn to_length(v: Bits<'_>, len: i32, explicit: bool) -> Result<usize> {
    let n = v.len();
    match usize::try_from(len) {
        Ok(len) if len > 0 && len <= LONGEST && len != n => {
            if !explicit {
                return Err(ExecError::new(
                    SqlState::StringDataLengthMismatch,
                    format!("bit string length {n} does not match type bit({len})"),
                ));
            }
            Ok(len)
        }
        _ => Ok(n),
    }
}

/// `varbit(value, length, explicit)`: a longer value is refused, or cut.
pub fn to_most(v: Bits<'_>, len: i32, explicit: bool) -> Result<usize> {
    let n = v.len();
    match usize::try_from(len) {
        Ok(len) if len > 0 && len < n => {
            if !explicit {
                return Err(ExecError::new(
                    SqlState::StringDataRightTruncation,
                    format!("bit string too long for type bit varying({len})"),
                ));
            }
            Ok(len)
        }
        _ => Ok(n),
    }
}

/// How many bits `bitfromint4` and `bitfromint8` make for a type's modifier.
pub fn length(typmod: i32) -> usize {
    match usize::try_from(typmod) {
        Ok(n) if n > 0 && n <= LONGEST => n,
        _ => 1,
    }
}

/// The last `n` bits of `v`, those before its first like that one.
pub fn from_int(v: i64, n: usize, out: &mut Vec<u8>) {
    let mut w = Writer::new(out);
    w.same(v < 0, n.saturating_sub(64));
    let n = n.min(64);
    w.bits(&v.to_be_bytes(), 64 - n, n);
    w.end();
}

/// Appends `a` and `b` combined byte by byte; `name` is what the error calls that.
pub fn combine(
    a: Bits<'_>,
    b: Bits<'_>,
    name: &str,
    f: impl Fn(u8, u8) -> u8,
    out: &mut Vec<u8>,
) -> Result<()> {
    same_size(a, b, name)?;
    out.extend(a.data.iter().zip(b.data).map(|(a, b)| f(*a, *b)));
    out.push(a.pad);
    Ok(())
}

/// The error of combining strings of two lengths.
pub fn same_size(a: Bits<'_>, b: Bits<'_>, name: &str) -> Result<()> {
    if a.len() == b.len() {
        return Ok(());
    }
    Err(ExecError::new(
        SqlState::StringDataLengthMismatch,
        format!("cannot {name} bit strings of different sizes"),
    ))
}

/// Appends `v` with each bit the other.
pub fn invert(v: Bits<'_>, out: &mut Vec<u8>) {
    out.extend(v.data.iter().map(|b| !b));
    if let (Some(last), false) = (out.last_mut(), v.is_empty()) {
        *last &= mask(v.pad);
    }
    out.push(v.pad);
}

/// Appends `v` with bit `n` as `to` says: `bitsetbit`.
pub fn set(v: Bits<'_>, n: i32, to: i32, out: &mut Vec<u8>) -> Result<()> {
    let n = v.index(n)?;
    if !matches!(to, 0 | 1) {
        return Err(ExecError::new(
            SqlState::InvalidParameterValue,
            "new bit must be 0 or 1",
        ));
    }
    let from = out.len();
    out.extend_from_slice(v.data);
    match to {
        0 => out[from + n / 8] &= !at(n),
        _ => out[from + n / 8] |= at(n),
    }
    out.push(v.pad);
    Ok(())
}
