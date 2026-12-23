//! A large right side put into its slots in steps that several threads take.
//! Chunks of its rows are hashed and dealt to parts of the slots, then each
//! part puts its rows into its slots: a cache holds those of a part, but not
//! all of them. What comes out is what [`Build::slot`] makes.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use super::build::Build;
use crate::batch::Column;
use crate::error::Result;
use crate::ops::crew::{Shared, Slot, Steps, Watch, take};
use crate::ops::{Context, Helpers, hash};

/// Rows in a chunk, and about as many in a part's slots: half a millisecond.
pub(super) const CHUNK: usize = 16 << 10;
/// The fewest rows worth other threads' help.
const LEAST: usize = 4 * CHUNK;
/// From so many rows on, one thread is faster this way, too.
const ALONE: usize = 8 * CHUNK;
/// The most parts: a chunk's rows go to so many places at once.
const PARTS: usize = 256;
/// Bytes a row takes while the slots are filled, besides what stays: its
/// hash and number.
pub(super) const BYTES_PER_ROW: usize = 8 + 4;

/// The rows of a chunk, those of one part side by side.
#[derive(Default)]
struct Dealt {
    hashes: Vec<u64>,
    rows: Vec<u32>,
    /// Where each part's begin, and the end.
    starts: Vec<u32>,
}

/// How the slots are cut into parts.
#[derive(Clone, Copy)]
struct Cut {
    slots: usize,
    /// A hash's slot shifted by this is its part.
    shift: u32,
    mask: u64,
}

impl Cut {
    fn new(rows: usize, slots: usize, mask: u64, chunk: usize) -> Cut {
        let parts = rows.div_ceil(chunk).next_power_of_two().min(PARTS);
        let shift = (slots / parts).max(1).ilog2();
        Cut { slots, shift, mask }
    }

    fn parts(self) -> usize {
        self.slots >> self.shift
    }

    fn slot(self, hash: u64) -> usize {
        (hash as usize) & (self.slots - 1)
    }
}

struct Deal {
    keys: Vec<Column>,
    rows: usize,
    chunk: usize,
    cut: Cut,
    chunks: Vec<Slot<Dealt>>,
}

impl Steps for Deal {
    fn count(&self) -> usize {
        self.chunks.len()
    }

    fn step(&self, i: usize) {
        let from = i * self.chunk;
        let at: Vec<u32> = (from as u32..(from + self.chunk).min(self.rows) as u32).collect();
        let mut hashes = vec![0; at.len()];
        for k in &self.keys {
            hash::hash_column(k, &at, &mut hashes);
        }
        let mut starts = vec![0u32; self.cut.parts() + 1];
        for h in &mut hashes {
            *h = hash::finish(*h) & self.cut.mask;
            starts[self.cut.slot(*h) >> self.cut.shift] += 1;
        }
        // Each part's end, which becomes its start as its rows are placed.
        let mut sum = 0;
        for s in &mut starts {
            sum += *s;
            *s = sum;
        }
        let mut dealt = Dealt {
            hashes: vec![0; at.len()],
            rows: vec![0; at.len()],
            starts,
        };
        // Newest first, as a slot has them.
        for (&h, &r) in hashes.iter().zip(&at) {
            let s = &mut dealt.starts[self.cut.slot(h) >> self.cut.shift];
            *s -= 1;
            dealt.hashes[*s as usize] = h;
            dealt.rows[*s as usize] = r;
        }
        self.chunks[i].set(dealt);
    }
}

struct Fill {
    keys: Vec<Column>,
    cut: Cut,
    chunks: Vec<Dealt>,
    /// Where each part's rows begin among all.
    bases: Vec<u32>,
    /// Those of [`Build`]. Each part writes its own places only; whoever ends
    /// the steps has seen all of them done.
    starts: Vec<AtomicU32>,
    order: Vec<AtomicU32>,
    hashes: Vec<AtomicU64>,
}

impl Steps for Fill {
    fn count(&self) -> usize {
        self.bases.len()
    }

    fn step(&self, part: usize) {
        let first = part << self.cut.shift;
        let slots = &self.starts[first..first + (1 << self.cut.shift)];
        let chunks = self.chunks.iter().map(|c| {
            let rows = c.starts[part] as usize..c.starts[part + 1] as usize;
            (&c.hashes[rows.clone()], &c.rows[rows])
        });
        for (hashes, _) in chunks.clone() {
            for &h in hashes {
                let n = &slots[self.cut.slot(h) - first];
                n.store(n.load(Relaxed) + 1, Relaxed);
            }
        }
        // Each slot's end, which becomes its start as its rows are placed.
        let mut sum = self.bases[part];
        for s in slots {
            sum += s.load(Relaxed);
            s.store(sum, Relaxed);
        }
        // Oldest first, from a slot's end down. A chunk has its newest first.
        for (hashes, rows) in chunks {
            for (&h, &r) in hashes.iter().zip(rows).rev() {
                let s = &slots[self.cut.slot(h) - first];
                let at = s.load(Relaxed) - 1;
                s.store(at, Relaxed);
                self.order[at as usize].store(r, Relaxed);
                self.hashes[at as usize].store(h, Relaxed);
            }
        }
    }
}

/// Whether to fill the slots of `rows` rows in steps.
pub(super) fn wanted(rows: usize, helpers: &Helpers) -> bool {
    rows >= ALONE || rows >= LEAST && helpers.may_come()
}

impl Build {
    /// [`Build::slot`] in steps.
    pub(super) fn slot_helped(
        &mut self,
        (slots, mask, chunk): (usize, u64, usize),
        shared: &Shared,
        watch: &mut Watch,
        cx: &Context<'_>,
    ) -> Result<()> {
        let n = self.rows;
        let cut = Cut::new(n, slots, mask, chunk);
        let deal = Deal {
            keys: std::mem::take(&mut self.keys),
            rows: n,
            chunk,
            cut,
            chunks: Slot::some(n.div_ceil(chunk)),
        };
        let Deal { keys, chunks, .. } = take(deal, shared, watch, cx)?;
        let chunks: Vec<Dealt> = chunks.into_iter().map(Slot::into).collect();
        let mut sum = 0;
        let bases = (0..cut.parts()).map(|p| {
            let of = chunks.iter().map(|c| c.starts[p + 1] - c.starts[p]);
            let base = sum;
            sum += of.sum::<u32>();
            base
        });
        let fill = Fill {
            bases: bases.collect(),
            keys,
            cut,
            chunks,
            starts: vec![0; slots + 1].into_iter().map(AtomicU32::new).collect(),
            order: vec![0; n].into_iter().map(AtomicU32::new).collect(),
            hashes: vec![0; n].into_iter().map(AtomicU64::new).collect(),
        };
        let done = take(fill, shared, watch, cx)?;
        let whole = |v: Vec<AtomicU32>| v.into_iter().map(AtomicU32::into_inner).collect();
        self.keys = done.keys;
        self.starts = whole(done.starts);
        self.starts[slots] = n as u32;
        self.order = whole(done.order);
        self.hashes = (done.hashes.into_iter())
            .map(AtomicU64::into_inner)
            .collect();
        Ok(())
    }
}

#[cfg(test)]
#[path = "slots_tests.rs"]
mod tests;
