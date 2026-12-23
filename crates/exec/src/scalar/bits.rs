//! `bit` and `bit varying`, as `varbit.c` reads, prints and changes them.
//!
//! A value is held as its bits, eight to a byte from the highest and the last byte filled up with
//! zeros, and then a byte that says how many bits those are: so values are equal when their bytes
//! are.

use std::cmp::Ordering;

use super::bits_made::size;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::func::kernel;
use crate::memory::MemoryBudget;

/// `VARBITMAXLEN`, the most bits a value may have.
pub(super) const LONGEST: usize = i32::MAX as usize - 7;

/// The bits of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bits<'a> {
    /// Eight to a byte, with zeros after the last.
    pub data: &'a [u8],
    /// How many bits of the last byte are not of the value.
    pub(super) pad: u8,
}

impl<'a> Bits<'a> {
    /// The value whose bytes are `b`, which this module wrote.
    #[inline]
    pub fn of(b: &'a [u8]) -> Bits<'a> {
        match b.split_last() {
            Some((&pad, data)) => Bits { data, pad },
            None => Bits { data: b, pad: 0 },
        }
    }

    /// The value whose bytes are `b`, if they are those of one.
    pub fn checked(b: &'a [u8]) -> Option<Bits<'a>> {
        let (&pad, data) = b.split_last()?;
        let whole = match data.last() {
            Some(last) => pad < 8 && last & mask(pad) == *last,
            None => pad == 0,
        };
        (whole && data.len() * 8 <= LONGEST + 7).then_some(Bits { data, pad })
    }

    /// How many bits it has.
    #[inline]
    pub fn len(self) -> usize {
        self.data.len() * 8 - usize::from(self.pad)
    }

    /// Whether it has none.
    #[inline]
    pub fn is_empty(self) -> bool {
        self.data.is_empty()
    }

    /// Its first `most` bits, and as many more as fill their last byte; or all of them.
    pub fn first(self, most: usize) -> Bits<'a> {
        match self.data.get(..most.div_ceil(8)) {
            Some(data) if data.len() < self.data.len() => Bits { data, pad: 0 },
            _ => self,
        }
    }

    /// Those from the first byte on that is not all zeros.
    pub(crate) fn after_zeros(self) -> Bits<'a> {
        let zeros = self.data.iter().take_while(|b| **b == 0).count();
        match &self.data[zeros..] {
            [] => Bits { data: &[], pad: 0 },
            data => Bits { data, ..self },
        }
    }

    /// Appends its text, a digit for each bit.
    pub fn write(self, out: &mut String) {
        // Not twice as much as whoever counts it has counted.
        out.reserve(self.len());
        // Many at a time, since each time what is appended is looked at for being text.
        self.digits(|part| out.push_str(std::str::from_utf8(part).unwrap_or_default()));
    }

    /// Appends its text, or fails if it is longer than any value or than what `budget` has.
    pub(crate) fn print(self, budget: Option<&MemoryBudget>, out: &mut String) -> Result<()> {
        if self.len() > kernel::LONGEST {
            return Err(kernel::too_long());
        }
        // Whoever keeps the text counts it from then on.
        Room::new(budget).fit(self.len())?;
        self.write(out);
        Ok(())
    }

    /// Tells `put` its text in parts.
    #[inline]
    pub(crate) fn digits(self, mut put: impl FnMut(&[u8])) {
        let mut left = self.len();
        for part in self.data.chunks(16) {
            let mut text = [0; 128];
            for (to, b) in text.as_chunks_mut::<8>().0.iter_mut().zip(part) {
                *to = digits(*b).to_le_bytes();
            }
            let text = &text[..left.min(part.len() * 8)];
            put(text);
            left -= text.len();
        }
    }

    /// The number its bits are, if it has no more than `most`, which is at most 64.
    pub fn number(self, most: usize) -> Option<u64> {
        if self.len() > most {
            return None;
        }
        let all = self.data.iter().fold(0, |all, b| all << 8 | u64::from(*b));
        Some(all.checked_shr(self.pad.into()).unwrap_or(0))
    }

    /// How many of its bits are set.
    pub fn ones(self) -> i64 {
        let (words, rest) = self.data.as_chunks::<8>();
        let words = words.iter().map(|w| u64::from_ne_bytes(*w).count_ones());
        let rest = rest.iter().map(|b| b.count_ones());
        words.chain(rest).map(i64::from).sum()
    }

    /// Whether bit `n` is set, counted from 0 at the left; an error if there is none.
    pub fn get(self, n: i32) -> Result<bool> {
        let n = self.index(n)?;
        Ok(self.data[n / 8] & at(n) != 0)
    }

    /// `n`, if it is one of its bits.
    pub(super) fn index(self, n: i32) -> Result<usize> {
        match usize::try_from(n) {
            Ok(i) if i < self.len() => Ok(i),
            _ => {
                let last = self.len() as i64 - 1;
                let message = format!("bit index {n} out of valid range (0..{last})");
                Err(ExecError::new(SqlState::ArraySubscriptError, message))
            }
        }
    }
}

/// `bit_cmp`: by the bits both have, then by how many each has.
impl Ord for Bits<'_> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        // Of two with the same bytes, that with fewer bits has more unused.
        self.data
            .cmp(other.data)
            .then_with(|| other.pad.cmp(&self.pad))
    }
}

impl PartialOrd for Bits<'_> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The bits of a last byte that `pad` leaves to the value.
#[inline]
pub(super) fn mask(pad: u8) -> u8 {
    0xFF << (pad & 7)
}

/// Bit `n` within its byte.
#[inline]
pub(super) fn at(n: usize) -> u8 {
    0x80 >> (n % 8)
}

/// Eight bytes from `i` on, the first the highest, with zeros for those that `b` lacks.
#[inline]
pub(super) fn word(b: &[u8], i: usize) -> u64 {
    let b = b.get(i..).unwrap_or_default();
    match b.first_chunk::<8>() {
        Some(w) => u64::from_be_bytes(*w),
        None => {
            let mut w = [0; 8];
            w[..b.len()].copy_from_slice(b);
            u64::from_be_bytes(w)
        }
    }
}

/// The digits of eight bits, the first in the lowest byte.
#[inline]
fn digits(b: u8) -> u64 {
    // A copy of the byte every nine bits brings its highest bit to the lowest of the first byte,
    // the next to that of the second, and so on.
    (u64::from(b).wrapping_mul(0x8040_2010_0804_0201) >> 7) & 0x0101_0101_0101_0101
        | 0x3030_3030_3030_3030
}

/// Eight bits from their digits, the first in the lowest byte; `None` if one is no digit.
#[inline]
fn eight(digits: [u8; 8]) -> Option<u8> {
    let v = u64::from_le_bytes(digits) ^ 0x3030_3030_3030_3030;
    if v & !0x0101_0101_0101_0101 != 0 {
        return None;
    }
    // The reverse of what `digits` does.
    Some((v.wrapping_mul(0x8040_2010_0804_0201) >> 56) as u8)
}

/// How many bits `s` says there are, whether its digits are any or not.
pub(super) fn count(s: &str) -> usize {
    match s.as_bytes() {
        [b'x' | b'X', digits @ ..] => 4 * digits.len(),
        [b'b' | b'B', digits @ ..] => digits.len(),
        digits => digits.len(),
    }
}

/// `bit_in` and `varbit_in` without a length: appends what `s` says.
pub fn parse(s: &str, out: &mut Vec<u8>) -> Result<()> {
    let (hex, digits) = match s.as_bytes() {
        [b'x' | b'X', ..] => (true, &s[1..]),
        [b'b' | b'B', ..] => (false, &s[1..]),
        _ => (false, s),
    };
    let b = digits.as_bytes();
    if hex {
        if b.len() > LONGEST / 4 {
            return Err(too_long());
        }
        out.reserve(b.len() / 2 + 2);
        for pair in b.chunks(2) {
            let digit = |b: &u8| (*b as char).to_digit(16);
            let (Some(high), Some(low)) = (digit(&pair[0]), pair.get(1).map_or(Some(0), digit))
            else {
                let bad = digits.chars().find(|c| !c.is_ascii_hexdigit());
                return Err(no_digit(bad, "hexadecimal"));
            };
            out.push((high << 4 | low) as u8);
        }
        out.push(if b.len() % 2 == 1 { 4 } else { 0 });
        return Ok(());
    }
    out.reserve(size(b.len()));
    let (whole, rest) = b.as_chunks::<8>();
    let mut last = [b'0'; 8];
    last[..rest.len()].copy_from_slice(rest);
    let last = (!rest.is_empty()).then_some(&last);
    for digits8 in whole.iter().chain(last) {
        let Some(b) = eight(*digits8) else {
            let bad = digits.chars().find(|c| !matches!(c, '0' | '1'));
            return Err(no_digit(bad, "binary"));
        };
        out.push(b);
    }
    out.push(((8 - rest.len()) % 8) as u8);
    Ok(())
}

#[cold]
fn no_digit(bad: Option<char>, kind: &str) -> ExecError {
    let bad = bad.map(String::from).unwrap_or_default();
    ExecError::new(
        SqlState::InvalidTextRepresentation,
        format!("\"{bad}\" is not a valid {kind} digit"),
    )
}

#[cold]
pub(super) fn too_long() -> ExecError {
    ExecError::new(
        SqlState::ProgramLimitExceeded,
        format!("bit string length exceeds the maximum allowed ({LONGEST})"),
    )
}

#[cfg(test)]
#[path = "bits_tests.rs"]
mod tests;
