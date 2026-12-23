//! `jsonb` as columns, rows and [`Datum::Jsonb`](super::Datum) hold it.
//!
//! A document is a container: an array, an object, or a lone scalar, which
//! is held as an array of one. As in an array of `types::array`, what
//! describes a container stands behind what is in it:
//!
//! - the values in turn; in an object first the keys, then the values. A
//!   string is its UTF-8 bytes, a number as `number` packs it, `null` and
//!   the booleans nothing, and a container is held as a document is;
//! - for each of them (`u32`), where it ends in the low 28 bits and what it
//!   is, its [`Tag`], in the high four;
//! - how many elements or pairs there are, with the [`Shape`] in the high
//!   four bits (`u32`).
//!
//! The keys of an object are distinct and ordered by length, then bytewise,
//! as Postgres orders them, so that one is found by its length most of the
//! time without a look at its bytes. A container in another is a document
//! by itself: `j -> 'a'` copies its bytes and builds nothing. Two equal
//! documents have equal bytes, unless a number in them has another scale.

use std::cmp::Ordering;

mod assign;
mod builder;
mod check;
mod compare;
mod edit;
pub(crate) mod number;
pub(crate) mod pick;
#[cfg(test)]
mod tests;
mod walk;
mod write;

pub(crate) use assign::assign;
pub use builder::Builder;
pub(crate) use builder::{Buffers, Rules};
pub(crate) use compare::{compare, contains, equal, hash};
pub(crate) use edit::{Edit, concat, delete_element, delete_keys, edit, object, strip_nulls};
pub use number::Decimal;
pub(crate) use number::Number;
pub(crate) use walk::{Around, Place};
pub use walk::{Token, Walk};
pub(crate) use write::{Notes, build};

use super::packed::le;

/// The most bytes a container's values take (`JENTRY_OFFLENMASK`).
pub(crate) const MAX_BYTES: usize = 0x0FFF_FFFF;
/// How deep containers nest: where Postgres runs out of stack is between
/// this and three times as deep, by its build.
pub(crate) const MAX_DEPTH: usize = 8_000;

const KIND_SHIFT: u32 = 28;

/// What a value in a container is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Tag {
    /// `null`.
    Null = 0,
    /// A string.
    String = 1,
    /// An integer of at most 38 digits.
    Int = 2,
    /// A number of at most 38 digits, with some after the point.
    Decimal = 3,
    /// Any other number.
    Big = 4,
    /// `false`.
    False = 5,
    /// `true`.
    True = 6,
    /// An array or an object.
    Container = 7,
}

impl Tag {
    #[inline]
    fn of(entry: u32) -> Option<Tag> {
        Some(match entry >> KIND_SHIFT {
            0 => Tag::Null,
            1 => Tag::String,
            2 => Tag::Int,
            3 => Tag::Decimal,
            4 => Tag::Big,
            5 => Tag::False,
            6 => Tag::True,
            7 => Tag::Container,
            _ => return None,
        })
    }

    /// Makes the last `len` bytes of `out`, a scalar's, a document.
    #[inline]
    pub(crate) fn close(self, len: usize, out: &mut Vec<u8>) {
        let end = len as u32 | (self as u32) << KIND_SHIFT;
        out.extend_from_slice(&end.to_le_bytes());
        out.extend_from_slice(&trailer(Shape::Scalar, 1));
    }

    #[inline]
    pub(crate) fn is_number(self) -> bool {
        matches!(self, Tag::Int | Tag::Decimal | Tag::Big)
    }
}

/// What a container is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Shape {
    /// `[..]`
    Array = 1,
    /// `{..}`
    Object = 2,
    /// A document that is one scalar.
    Scalar = 3,
}

/// One value in a container.
#[derive(Clone, Copy, Debug)]
pub struct Item<'a> {
    /// What it is.
    pub tag: Tag,
    /// Its bytes: a string's are its text.
    pub bytes: &'a [u8],
}

impl<'a> Item<'a> {
    /// `null`.
    pub const NULL: Item<'static> = Item {
        tag: Tag::Null,
        bytes: &[],
    };

    /// A string.
    pub fn string(bytes: &'a [u8]) -> Item<'a> {
        Item {
            tag: Tag::String,
            bytes,
        }
    }

    /// `true` or `false`.
    pub fn bool(b: bool) -> Item<'static> {
        Item {
            tag: if b { Tag::True } else { Tag::False },
            bytes: &[],
        }
    }

    /// An array or an object, of a document's bytes.
    pub(crate) fn nested(bytes: &'a [u8]) -> Item<'a> {
        Item {
            tag: Tag::Container,
            bytes,
        }
    }

    /// The value that a document is: a scalar, or all of it.
    pub(crate) fn whole(doc: &'a [u8]) -> Item<'a> {
        JsonbRef::of(doc).scalar().unwrap_or(Item::nested(doc))
    }

    /// The array or object it is.
    #[inline]
    pub(crate) fn container(self) -> Option<JsonbRef<'a>> {
        (self.tag == Tag::Container).then(|| JsonbRef::of(self.bytes))
    }

    /// The number it is.
    #[inline]
    pub(crate) fn number(self) -> Option<Number<'a>> {
        self.tag
            .is_number()
            .then(|| Number::unpack(self.tag, self.bytes))
    }

    /// The digits of the number it is.
    pub fn decimal(self) -> Option<Decimal<'a>> {
        self.number().map(Number::decimal)
    }

    /// Appends the document that is this value alone.
    #[inline]
    pub(crate) fn write(self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.bytes);
        if self.tag != Tag::Container {
            self.tag.close(self.bytes.len(), out);
        }
    }
}

fn trailer(shape: Shape, len: usize) -> [u8; 4] {
    (len as u32 | (shape as u32) << KIND_SHIFT).to_le_bytes()
}

/// A container's parts, borrowed from its bytes.
#[derive(Clone, Copy, Debug)]
pub struct JsonbRef<'a> {
    shape: Shape,
    len: usize,
    data: &'a [u8],
    ends: &'a [u8],
}

impl<'a> JsonbRef<'a> {
    /// The document that `b` holds; `None` if its lengths do not add up.
    /// What is in it is not looked at: see [`JsonbRef::checked`].
    #[inline]
    pub fn new(b: &'a [u8]) -> Option<JsonbRef<'a>> {
        let (rest, tail) = b.split_last_chunk::<4>()?;
        let tail = u32::from_le_bytes(*tail);
        let len = tail as usize & MAX_BYTES;
        let (shape, entries) = match tail >> KIND_SHIFT {
            1 => (Shape::Array, len),
            2 => (Shape::Object, 2 * len),
            3 if len == 1 => (Shape::Scalar, 1),
            _ => return None,
        };
        let (data, ends) = rest.split_at_checked(rest.len().checked_sub(4 * entries)?)?;
        Some(JsonbRef {
            shape,
            len,
            data,
            ends,
        })
    }

    /// The document of a value made by this crate, or checked by it.
    #[inline]
    pub(crate) fn of(b: &'a [u8]) -> JsonbRef<'a> {
        JsonbRef::new(b).expect("a whole jsonb document")
    }

    /// An array, an object or a scalar.
    #[inline]
    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// How many elements or pairs it has.
    #[inline]
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn entry(&self, i: usize) -> u32 {
        u32::from_le_bytes(le(&self.ends[4 * i..]))
    }

    /// Where the bytes of entry `i` start.
    #[inline]
    fn start(&self, i: usize) -> usize {
        match i {
            0 => 0,
            _ => self.entry(i - 1) as usize & MAX_BYTES,
        }
    }

    #[inline]
    fn item(&self, i: usize) -> Item<'a> {
        self.item_from(i, self.start(i))
    }

    /// Entry `i`, whose bytes start at `start`.
    #[inline]
    fn item_from(&self, i: usize, start: usize) -> Item<'a> {
        let entry = self.entry(i);
        Item {
            tag: Tag::of(entry).unwrap_or(Tag::Null),
            bytes: &self.data[start..entry as usize & MAX_BYTES],
        }
    }

    /// Key `i` of an object.
    #[inline]
    pub(crate) fn key(&self, i: usize) -> &'a [u8] {
        &self.data[self.start(i)..self.entry(i) as usize & MAX_BYTES]
    }

    /// Element `i`, or the value of pair `i`.
    #[inline]
    pub(crate) fn value(&self, i: usize) -> Item<'a> {
        match self.shape {
            Shape::Object => self.item(self.len + i),
            _ => self.item(i),
        }
    }

    /// How many entries it has: a pair has two.
    #[inline]
    fn entries(&self) -> usize {
        self.ends.len() / 4
    }

    /// The scalar that is all of the document.
    #[inline]
    pub(crate) fn scalar(&self) -> Option<Item<'a>> {
        (self.shape == Shape::Scalar).then(|| self.item(0))
    }

    /// Every element or pair's value.
    pub(crate) fn values(self) -> impl Iterator<Item = Item<'a>> {
        (0..self.len).map(move |i| self.value(i))
    }

    /// Which pair of an object has this key.
    #[inline]
    pub(crate) fn find(&self, key: &[u8]) -> Option<usize> {
        match self.shape {
            Shape::Object => self.search(key, 0).ok(),
            _ => None,
        }
    }

    /// The same among the pairs from `from` on, or which pair the key would
    /// go before.
    #[inline]
    fn search(&self, key: &[u8], mut from: usize) -> Result<usize, usize> {
        let mut to = self.len;
        while from < to {
            let mid = (from + to) / 2;
            let start = self.start(mid);
            let len = (self.entry(mid) as usize & MAX_BYTES) - start;
            // Its bytes are looked at only if the length is right.
            let order = len
                .cmp(&key.len())
                .then_with(|| self.data[start..start + len].cmp(key));
            match order {
                Ordering::Less => from = mid + 1,
                Ordering::Greater => to = mid,
                Ordering::Equal => return Ok(mid),
            }
        }
        Err(from)
    }

    /// The value of an object's key.
    #[inline]
    pub(crate) fn get(&self, key: &[u8]) -> Option<Item<'a>> {
        self.find(key).map(|i| self.value(i))
    }

    /// Element `at` of an array, or from its end if that is negative; a
    /// scalar is the only element of itself, as in Postgres.
    #[inline]
    pub(crate) fn element(&self, at: i32) -> Option<Item<'a>> {
        let at = self.index(at).filter(|_| self.shape != Shape::Object)?;
        Some(self.value(at))
    }

    /// Which element that is, if there is such.
    #[inline]
    fn index(&self, at: i32) -> Option<usize> {
        let at = match at {
            0.. => at as usize,
            _ => self.len.checked_sub(at.unsigned_abs() as usize)?,
        };
        (at < self.len).then_some(at)
    }

    /// Whether `key` is a key of it, or a string among its elements
    /// (`jsonb ? text`).
    #[inline]
    pub(crate) fn has(&self, key: &[u8]) -> bool {
        match self.shape {
            Shape::Object => self.find(key).is_some(),
            _ => self
                .values()
                .any(|v| v.tag == Tag::String && v.bytes == key),
        }
    }
}

/// The order of an object's keys (`lengthCompareJsonbString`).
#[inline]
pub(crate) fn key_order(a: &[u8], b: &[u8]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
