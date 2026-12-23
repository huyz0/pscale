//! Writes an array front to back.

use super::{ArrayRef, Dim, HAS_NULLS, MAX_BYTES, MAX_ITEMS, TAIL, tag, too_large};
use crate::batch::offset;
use crate::error::Result;
use crate::eval::room::{FREE, Room};
use crate::memory::MemoryBudget;
use crate::types::TypeKind;
use crate::types::packed::width;

/// Writes arrays, one after another, each behind what its buffer holds
/// already: every element's bytes, then [`ArrayWriter::item`] or, with no
/// bytes, [`ArrayWriter::null`], then [`ArrayWriter::finish`].
#[derive(Debug)]
pub(crate) struct ArrayWriter<'e> {
    element: TypeKind,
    width: usize,
    /// Where this array's elements start in the buffer.
    from: usize,
    len: usize,
    ends: Vec<u32>,
    /// As long as its last null needs; empty without one.
    nulls: Vec<u8>,
    room: Room<'e>,
    /// The length of the buffer that is counted by who gave it.
    counted: usize,
    /// How many bytes there is room for.
    most: usize,
}

impl<'e> ArrayWriter<'e> {
    /// One whose memory beside the buffer it writes to, and what it adds to
    /// that past the room it finds, counts against `budget`.
    pub(crate) fn new(element: TypeKind, budget: Option<&'e MemoryBudget>) -> ArrayWriter<'e> {
        ArrayWriter {
            element: tag(element),
            width: width(element).unwrap_or(0),
            from: 0,
            len: 0,
            ends: Vec::new(),
            nulls: Vec::new(),
            room: Room::new(budget),
            counted: 0,
            most: FREE,
        }
    }

    /// Begins an array at the end of `out`.
    pub(crate) fn start(&mut self, out: &Vec<u8>) {
        self.counted = out.capacity();
        self.from = out.len();
        self.len = 0;
        self.ends.clear();
        self.nulls.clear();
    }

    /// How many elements it has so far.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Ends an element, whose bytes `out` has.
    #[inline]
    pub(crate) fn item(&mut self, out: &[u8]) -> Result<()> {
        if self.width == 0 {
            self.ends.push(offset(out.len() - self.from)?);
        }
        self.len += 1;
        self.check(out)
    }

    /// Fails once the array is longer than any may be, or than the budget
    /// has room for.
    #[inline]
    fn check(&mut self, out: &[u8]) -> Result<()> {
        // The next element's end is counted before it is there.
        let beside = 4 * (self.ends.len() + 1) + self.nulls.len();
        let bytes = beside + out.len().saturating_sub(self.counted);
        if self.len > MAX_ITEMS || bytes > self.most || out.len() - self.from > MAX_BYTES {
            return self.grow(bytes, out.len() - self.from);
        }
        Ok(())
    }

    #[cold]
    fn grow(&mut self, bytes: usize, len: usize) -> Result<()> {
        if self.len > MAX_ITEMS {
            return Err(too_large(MAX_ITEMS));
        }
        if len > MAX_BYTES {
            return Err(too_large(MAX_BYTES));
        }
        self.most = bytes.next_power_of_two();
        self.room.fit(self.most)
    }

    /// Ends `n` elements at once, of a kind whose values are of one length.
    pub(crate) fn fixed(&mut self, n: usize, out: &[u8]) -> Result<()> {
        self.len += n;
        self.check(out)
    }

    /// Adds a null.
    pub(crate) fn null(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let i = self.len;
        self.nulls.resize(i / 8 + 1, 0);
        self.nulls[i / 8] |= 1 << (i % 8);
        out.resize(out.len() + self.width, 0);
        self.item(out)
    }

    /// Adds a packed element, or a null.
    #[inline]
    pub(crate) fn push(&mut self, item: Option<&[u8]>, out: &mut Vec<u8>) -> Result<()> {
        match item {
            None => self.null(out),
            Some(b) => {
                out.extend_from_slice(b);
                self.item(out)
            }
        }
    }

    /// Adds the elements `range` of `a`, whose kind is this one's.
    pub(crate) fn extend(
        &mut self,
        a: &ArrayRef<'_>,
        range: std::ops::Range<usize>,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        if self.width > 0 && !a.has_nulls() {
            out.extend_from_slice(&a.data[range.start * a.width..range.end * a.width]);
            self.len += range.len();
            return self.check(out);
        }
        range
            .into_iter()
            .try_for_each(|i| self.push(a.item(i), out))
    }

    /// The bytes that [`ArrayWriter::finish`] appends for `ndim` dimensions.
    pub(crate) fn tail(&self, ndim: usize) -> usize {
        4 * self.ends.len() + self.len.div_ceil(8) + 8 * ndim + TAIL
    }

    /// Ends the array, whose dimensions have as many elements as it does.
    pub(crate) fn finish(&mut self, dims: &[Dim], out: &mut Vec<u8>) {
        out.reserve(self.tail(dims.len()));
        for e in &self.ends {
            out.extend_from_slice(&e.to_le_bytes());
        }
        if !self.nulls.is_empty() {
            self.nulls.resize(self.len.div_ceil(8), 0);
            out.extend_from_slice(&self.nulls);
        }
        let dims = if self.len == 0 { &[] } else { dims };
        for d in dims {
            out.extend_from_slice(&d.len.to_le_bytes());
            out.extend_from_slice(&d.lower.to_le_bytes());
        }
        out.extend_from_slice(&self.element.oid().to_le_bytes());
        let nulls = if self.nulls.is_empty() { 0 } else { HAS_NULLS };
        out.push(dims.len() as u8 | nulls);
    }
}

#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
