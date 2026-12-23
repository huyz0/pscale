//! How a document is made of parts of others: what is not changed is
//! copied, many values at once.

use super::builder::too_large;
use super::{
    Around, Buffers, Builder, Item, JsonbRef, KIND_SHIFT, MAX_BYTES, MAX_DEPTH, Shape, Tag, trailer,
};
use crate::error::Result;
use crate::func::kernel::Out;
use crate::memory::Reservation;
use crate::scalar::json::too_deep;

/// What a [`Writer`] keeps from one document to the next.
#[derive(Default)]
pub(crate) struct Notes {
    /// The ends of the values written, of every container not closed.
    ends: Vec<u32>,
    /// For whoever writes.
    pub(super) order: Vec<u32>,
    /// For documents that are built.
    pub(super) built: Buffers,
}

/// Appends the document that `f` notes in a builder.
pub(crate) fn build<'a>(
    out: &mut Out<'_>,
    f: impl FnOnce(&mut Builder<'a, '_>) -> Result<()>,
) -> Result<()> {
    let from = out.buffer().len();
    let mut builder = Builder::with(std::mem::take(&mut out.notes.built), out.budget());
    f(&mut builder)?;
    builder.finish(out)?;
    out.notes.built = builder.buffers();
    fits(&out.buffer()[from..])
}

impl Notes {
    /// How many notes there is room for.
    pub(super) fn kept(&self) -> usize {
        self.ends.capacity() + self.order.capacity()
    }
}

/// A container that is being written.
#[derive(Clone, Copy)]
pub(super) struct Open {
    shape: Shape,
    /// Where it starts in the output, and its values among the ends.
    start: usize,
    ends: usize,
}

/// Writes a document behind what a function has written.
pub(super) struct Writer<'o, 'b> {
    pub(super) out: &'o mut Out<'b>,
    pub(super) notes: Notes,
    from: usize,
    _beside: Option<Reservation>,
}

/// The most notes that are kept.
const KEPT: usize = 16 << 10;

impl<'o, 'b> Writer<'o, 'b> {
    /// One of a document that takes about `bytes`.
    pub(super) fn new(bytes: usize, out: &'o mut Out<'b>) -> Result<Writer<'o, 'b>> {
        let mut notes = std::mem::take(&mut out.notes);
        notes.ends.clear();
        notes.order.clear();
        let from = out.spare(bytes)?.len();
        // An entry takes at least as much of the document as its note.
        let _beside = out.beside(bytes)?;
        Ok(Writer {
            out,
            notes,
            from,
            _beside,
        })
    }

    /// Ends the document.
    pub(super) fn finish(mut self) -> Result<()> {
        self.keep();
        fits(&self.out.buffer()[self.from..])
    }

    fn keep(&mut self) {
        if self.notes.kept() <= KEPT {
            self.out.notes = std::mem::take(&mut self.notes);
        }
    }

    /// Takes back what is written, and gives `whole` instead.
    pub(super) fn instead(mut self, whole: &[u8]) -> Result<()> {
        self.out.buffer().truncate(self.from);
        self.keep();
        self.out.put(whole)
    }

    /// Begins a container.
    #[inline]
    pub(super) fn open(&mut self, shape: Shape) -> Open {
        Open {
            shape,
            start: self.out.buffer().len(),
            ends: self.notes.ends.len(),
        }
    }

    /// Where the next value starts, which has `len` bytes.
    #[inline]
    fn place(&mut self, of: &Open, len: usize) -> Result<usize> {
        let at = self.out.spare(len)?.len() - of.start;
        if at + len > MAX_BYTES {
            return Err(too_large(of.shape));
        }
        Ok(at)
    }

    /// Entries `from..to` of a container: its keys come before its values.
    #[inline]
    pub(super) fn run(
        &mut self,
        of: &Open,
        other: &JsonbRef<'_>,
        from: usize,
        to: usize,
    ) -> Result<()> {
        if from >= to {
            return Ok(());
        }
        let (start, end) = (other.start(from), other.start(to));
        let at = self.place(of, end - start)?;
        self.out.buffer().extend_from_slice(&other.data[start..end]);
        // What an entry is stands above where it ends, which stays below.
        let moved = (at as u32).wrapping_sub(start as u32);
        let entries = other.ends[4 * from..4 * to].as_chunks::<4>().0;
        let ends = entries.iter().map(|e| u32::from_le_bytes(*e));
        self.notes.ends.extend(ends.map(|e| e.wrapping_add(moved)));
        Ok(())
    }

    /// One value or key.
    #[inline]
    pub(super) fn item(&mut self, of: &Open, item: Item<'_>) -> Result<()> {
        let at = self.place(of, item.bytes.len())?;
        self.out.buffer().extend_from_slice(item.bytes);
        self.note(at + item.bytes.len(), item.tag);
        Ok(())
    }

    #[inline]
    fn note(&mut self, end: usize, tag: Tag) {
        self.notes
            .ends
            .push(end as u32 | (tag as u32) << KIND_SHIFT);
    }

    /// Ends a container of `len` elements or pairs, which is a value of
    /// `around` if there is one.
    #[inline]
    pub(super) fn close(&mut self, of: Open, len: usize, around: Option<&Open>) -> Result<()> {
        let ends = &self.notes.ends[of.ends..];
        let out = self.out.spare(4 * ends.len() + 4)?;
        for e in ends {
            out.extend_from_slice(&e.to_le_bytes());
        }
        out.extend_from_slice(&trailer(of.shape, len));
        self.notes.ends.truncate(of.ends);
        if let Some(around) = around {
            let end = self.place(around, 0)?;
            self.note(end, Tag::Container);
        }
        Ok(())
    }
}

/// `54001` if a document nests deeper than one may.
pub(super) fn fits(b: &[u8]) -> Result<()> {
    // A container in another takes eight bytes besides what is in it, so a
    // short one at this depth can not reach too deep.
    let may = |b: &[u8], depth: usize| b.len() >= 8 * (MAX_DEPTH - depth);
    if !may(b, 1) {
        return Ok(());
    }
    // The containers around, each with the value that is next.
    let mut around = Around::default();
    let mut now = (JsonbRef::of(b), 0);
    loop {
        let depth = around.len() + 1;
        let (of, next) = &mut now;
        let inner = (*next..of.len).find_map(|i| {
            let inner = of.value(i);
            let deep = inner.tag == Tag::Container && may(inner.bytes, depth);
            deep.then_some((i, inner.bytes))
        });
        match inner {
            Some(_) if depth == MAX_DEPTH => return Err(too_deep()),
            Some((i, inner)) => {
                *next = i + 1;
                around.push(now);
                now = (JsonbRef::of(inner), 0);
            }
            None => match around.pop() {
                Some(outer) => now = outer,
                None => return Ok(()),
            },
        }
    }
}
