//! `tsvector`: the lexemes of a text in order, each with its places.
//!
//! A value is the bytes that follow the length in Postgres on a little-endian
//! machine: the count of lexemes, four bytes; an entry of four bytes for each,
//! which has whether it has places (one bit), its length (eleven) and where it
//! is (twenty); then the lexemes, each followed, from an even offset on, by
//! the count of its places and these, two bytes each. A place has its weight
//! in the upper two bits.
//!
//! The same lexemes and places always give the same bytes.

pub mod build;
pub mod change;
mod read;
mod wire;
mod write;

pub use read::read;
pub(crate) use read::{Fault, Lexer, is_operator, is_space};
pub(crate) use wire::quote;
pub use wire::{print, receive, send};
pub(crate) use write::Writer;

use crate::refused::{LIMIT, PARAMETER, Refused, refused};
use std::cmp::Ordering;
use std::ops::Range;

/// The most bytes of lexemes and places in a vector.
pub(crate) const MAX_BYTES: usize = (1 << 20) - 1;
/// The most places of a lexeme.
pub(crate) const MAX_PLACES: usize = 256;
/// The last place there is: later ones count as this.
pub(crate) const LAST_PLACE: u16 = (1 << 14) - 1;

/// A place in a text and the weight of what is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place(u16);

/// A place as it is stored.
pub(crate) type Stored = [u8; 2];

impl Place {
    /// The place with weight D.
    pub(crate) fn new(at: u32) -> Self {
        // At most 14 bits are left.
        Self(at.min(u32::from(LAST_PLACE)) as u16)
    }

    /// The place, of whose number only the lower 14 bits stay.
    pub(crate) fn wrapped(at: i32) -> Self {
        Self(at as u16 & LAST_PLACE)
    }

    #[inline]
    pub(crate) fn load(stored: Stored) -> Self {
        Self(u16::from_le_bytes(stored))
    }

    #[inline]
    pub(crate) fn stored(self) -> Stored {
        self.0.to_le_bytes()
    }

    /// Where, from 1.
    pub fn at(self) -> u16 {
        self.0 & LAST_PLACE
    }

    /// The weight.
    pub fn weight(self) -> Weight {
        match self.0 >> 14 {
            0 => Weight::D,
            1 => Weight::C,
            2 => Weight::B,
            _ => Weight::A,
        }
    }

    /// The same place with another weight.
    pub(crate) fn weighing(self, weight: Weight) -> Self {
        Self(self.at() | (weight as u16) << 14)
    }
}

/// How much a lexeme matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Weight {
    /// What a lexeme has at first.
    D,
    /// More than `D`.
    C,
    /// More than `C`.
    B,
    /// The most.
    A,
}

impl Weight {
    /// The weight that a value of `"char"` names.
    pub fn named(name: u8) -> Result<Self, Refused> {
        match name.to_ascii_lowercase() {
            b'a' => Ok(Self::A),
            b'b' => Ok(Self::B),
            b'c' => Ok(Self::C),
            b'd' => Ok(Self::D),
            _ if (b' '..0x7f).contains(&name) => Err(refused(
                PARAMETER,
                format!("unrecognized weight: \"{}\"", char::from(name)),
            )),
            _ => Err(refused(
                PARAMETER,
                format!("unrecognized weight: \"\\{name:03o}\""),
            )),
        }
    }

    /// Its letter.
    pub fn letter(self) -> u8 {
        b'D' - self as u8
    }
}

/// The places of a lexeme, in order.
#[derive(Clone, Copy, Debug, Default)]
pub struct Places<'a>(pub(crate) &'a [Stored]);

impl<'a> Places<'a> {
    /// How many.
    pub fn len(self) -> usize {
        self.0.len()
    }

    /// Whether the lexeme has none.
    pub fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    /// Each.
    pub fn iter(self) -> impl DoubleEndedIterator<Item = Place> + ExactSizeIterator + 'a {
        self.0.iter().map(|place| Place::load(*place))
    }
}

/// A value of `tsvector`.
///
/// Bytes that are none give a wrong answer or a panic, never anything worse.
#[derive(Clone, Copy, Debug)]
pub struct Vector<'a> {
    entries: &'a [[u8; 4]],
    data: &'a [u8],
}

impl<'a> Vector<'a> {
    /// The value in these bytes.
    pub fn new(bytes: &'a [u8]) -> Self {
        let (count, rest) = bytes.split_first_chunk().unwrap_or((&[0; 4], &[]));
        let (entries, _) = rest.as_chunks();
        let entries = &entries[..u32::from_le_bytes(*count) as usize];
        Self {
            entries,
            data: &rest[4 * entries.len()..],
        }
    }

    /// The value in stored bytes, if each lexeme is within them. Places that
    /// are not are left out when they are read.
    pub fn checked(bytes: &'a [u8]) -> Option<Self> {
        let (count, rest) = bytes.split_first_chunk()?;
        let entries = rest
            .as_chunks()
            .0
            .get(..u32::from_le_bytes(*count) as usize)?;
        let data = &rest[4 * entries.len()..];
        let end = |entry: &[u8; 4]| {
            let entry = u32::from_le_bytes(*entry);
            (entry >> 12) + (entry >> 1 & 0x7ff)
        };
        let end = entries.iter().map(end).fold(0, u32::max);
        (end as usize <= data.len()).then_some(Self { entries, data })
    }

    /// How many lexemes it has.
    pub fn len(self) -> usize {
        self.entries.len()
    }

    /// Whether it has none.
    pub fn is_empty(self) -> bool {
        self.entries.is_empty()
    }

    /// The lexeme of this number.
    #[inline]
    pub fn lexeme(self, n: usize) -> &'a [u8] {
        let (at, len) = self.span(n);
        &self.data[at..at + len]
    }

    /// Where a lexeme is and how long.
    #[inline]
    fn span(self, n: usize) -> (usize, usize) {
        let entry = u32::from_le_bytes(self.entries[n]);
        ((entry >> 12) as usize, (entry >> 1 & 0x7ff) as usize)
    }

    /// The places of a lexeme.
    #[inline]
    pub fn places(self, n: usize) -> Places<'a> {
        Places(self.data[self.places_at(n)].as_chunks().0)
    }

    /// Where the places of a lexeme are.
    #[inline]
    fn places_at(self, n: usize) -> Range<usize> {
        if self.entries[n][0] & 1 == 0 {
            return 0..0;
        }
        let (at, len) = self.span(n);
        let at = (at + len).next_multiple_of(2);
        let count = self.data.get(at..).and_then(<[u8]>::first_chunk);
        let count = usize::from(u16::from_le_bytes(*count.unwrap_or(&[0; 2])));
        let places = at + 2..at + 2 + 2 * count;
        // Damaged ones are none.
        if places.end <= self.data.len() {
            places
        } else {
            0..0
        }
    }

    /// Each lexeme with its places.
    pub fn iter(self) -> impl Iterator<Item = (&'a [u8], Places<'a>)> {
        (0..self.len()).map(move |n| (self.lexeme(n), self.places(n)))
    }

    /// The number of a lexeme, or that of the first one after it.
    pub(crate) fn find(self, lexeme: &[u8]) -> Result<usize, usize> {
        let first = head(lexeme);
        let (mut low, mut high) = (0, self.entries.len());
        while low < high {
            let middle = low.midpoint(high);
            let (other, len) = self.head(middle);
            if first < other {
                high = middle;
            } else if first > other {
                low = middle + 1;
            } else if len.max(lexeme.len()) <= 8 {
                return Ok(middle);
            } else {
                match lexeme.cmp(self.lexeme(middle)) {
                    Ordering::Less => high = middle,
                    Ordering::Greater => low = middle + 1,
                    Ordering::Equal => return Ok(middle),
                }
            }
        }
        Err(low)
    }

    /// The first eight bytes of a lexeme, as [`head`] gives them, and how many
    /// it has.
    #[inline]
    fn head(self, n: usize) -> (u64, usize) {
        let (at, len) = self.span(n);
        let first = match self.data.get(at..).and_then(<[u8]>::first_chunk) {
            // What follows the lexeme does not count.
            Some(bytes) if len > 0 => {
                u64::from_be_bytes(*bytes) & (u64::MAX << (8 * (8 - len.min(8))))
            }
            _ => head(self.lexeme(n)),
        };
        (first, len)
    }

    /// Postgres's order, which goes by the length of the value first.
    pub fn compare(self, other: Self) -> Ordering {
        let bytes = |v: Self| 4 * v.entries.len() + v.data.len();
        bytes(self)
            .cmp(&bytes(other))
            .then_with(|| self.len().cmp(&other.len()))
            .then_with(|| {
                self.iter()
                    .zip(other.iter())
                    .map(|((a, at), (b, bt))| {
                        bt.is_empty()
                            .cmp(&at.is_empty())
                            .reverse()
                            .then_with(|| a.cmp(b))
                            .then_with(|| bt.len().cmp(&at.len()))
                            .then_with(|| {
                                let key = |p: Place| (p.at(), p.weight());
                                bt.iter().map(key).cmp(at.iter().map(key))
                            })
                    })
                    .find(|order| order.is_ne())
                    .unwrap_or(Ordering::Equal)
            })
    }
}

/// The first eight bytes, zeros for those it lacks: these compare as lexemes
/// do, but for longer ones that start alike. No lexeme has a zero byte.
#[inline]
pub(crate) fn head(lexeme: &[u8]) -> u64 {
    if let Some(bytes) = lexeme.first_chunk() {
        return u64::from_be_bytes(*bytes);
    }
    let head = lexeme
        .iter()
        .fold(0, |head, byte| head << 8 | u64::from(*byte));
    // No more than seven bytes; none at all is 0 either way.
    head << ((8 * (8 - lexeme.len())) & 63)
}

pub(crate) fn too_long(bytes: usize) -> Refused {
    refused(
        LIMIT,
        format!("string is too long for tsvector ({bytes} bytes, max {MAX_BYTES} bytes)"),
    )
}

pub(crate) fn word_too_long(bytes: usize) -> Refused {
    let max = crate::dictionary::MAX_LEXEME;
    refused(
        LIMIT,
        format!("word is too long ({bytes} bytes, max {max} bytes)"),
    )
}
