//! The fields of a `jsonb` document that a query reads, copied without the others.

use std::cell::Cell;

use super::block::keep;
use super::corrupt;
use crate::batch::offset;
use crate::error::Result;
use crate::types::Datum;
use crate::types::jsonb::pick::MOST;
use crate::types::jsonb::{JsonbRef, Shape, key_order};

/// How many documents are asked for at once.
const TOGETHER: usize = 16;

/// Reads a byte of each cache line that a field of `docs` is likely found by. Documents lie apart in memory, and
/// a search waits for each line before it knows the next; here the processor waits for all of them side
/// by side.
fn touch<'a>(docs: impl Iterator<Item = &'a [u8]>) {
    let mut read = 0;
    for doc in docs {
        // The table of what is in it is at its end, the keys are at its start.
        let (start, end) = doc.split_at(doc.len().saturating_sub(4 * 64));
        for lines in [&start[..start.len().min(64)], end] {
            read |= lines.iter().step_by(64).fold(0, |a, b| a | b);
        }
        read |= doc.last().unwrap_or(&0);
    }
    std::hint::black_box(read);
}

/// How many documents are looked at before it is decided whether to go on like this.
const SAMPLE: usize = 256;

/// What leaving fields out must save of a document, in bytes, for finding the others to take less time than copying
/// and checking all: so many, and so many more for each field that is looked for (`benches/fields.rs`).
const WORTH: (usize, usize) = (32, 56);

/// The documents read since it was last decided.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Seen {
    docs: usize,
    /// Of the fields left out.
    spared: usize,
}

/// Keys of objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fields {
    /// In an object's order, each once.
    keys: Vec<Box<[u8]>>,
}

impl Fields {
    /// The keys that `values` name: each is one, or a document whose keys they are, and a null names none.
    /// None if there are too many, or a value names no keys.
    pub fn new(values: &[Datum]) -> Option<Fields> {
        let mut keys: Vec<Box<[u8]>> = Vec::new();
        for value in values {
            match value {
                Datum::Null => {}
                Datum::Text(key) => keys.push(key.as_bytes().into()),
                Datum::Jsonb(doc) => {
                    let doc = JsonbRef::checked(doc).filter(|d| d.shape() == Shape::Object)?;
                    if doc.len() > MOST {
                        return None;
                    }
                    keys.extend((0..doc.len()).map(|i| doc.key(i).into()));
                }
                _ => return None,
            }
        }
        keys.sort_unstable_by(|a, b| key_order(a, b));
        keys.dedup();
        (keys.len() <= MOST).then_some(Fields { keys })
    }

    /// Copies each of `docs` to `out` with these fields alone, and notes where it ends there.
    pub(super) fn copy_all<'a>(
        &self,
        mut docs: impl Iterator<Item = Option<&'a [u8]>>,
        ends: &mut Vec<u32>,
        out: &mut Vec<u8>,
        seen: &Cell<Seen>,
    ) -> Result<()> {
        let mut now = seen.get();
        let mut next = [None; TOGETHER];
        loop {
            let mut n = 0;
            for (slot, doc) in next.iter_mut().zip(&mut docs) {
                *slot = doc;
                n += 1;
            }
            touch(next[..n].iter().copied().flatten());
            for doc in &next[..n] {
                if let Some(doc) = doc {
                    let from = out.len();
                    let copied = self.copy(doc, out);
                    copied.ok_or_else(|| corrupt("a malformed jsonb document".into()))?;
                    now.docs += 1;
                    now.spared += doc.len().saturating_sub(out.len() - from);
                }
                ends.push(offset(out.len())?);
            }
            if n < TOGETHER {
                seen.set(now);
                return Ok(());
            }
        }
    }

    /// Whether to go on with the documents behind those seen, which it forgets once they were enough to tell.
    pub(super) fn pays(&self, seen: &Cell<Seen>) -> bool {
        let Seen { docs, spared } = seen.get();
        if docs < SAMPLE {
            return true;
        }
        seen.set(Seen::default());
        spared >= docs * (WORTH.0 + WORTH.1 * self.keys.len())
    }

    /// Appends the object `doc` with these fields alone, or another document whole; `None` if it cannot be
    /// read. What it leaves out is not looked at.
    fn copy(&self, doc: &[u8], out: &mut Vec<u8>) -> Option<()> {
        let whole = JsonbRef::new(doc)?;
        if whole.shape() != Shape::Object {
            keep(out, doc);
            return Some(());
        }
        whole.pick(self.keys.iter().map(|k| &**k), out)
    }
}
