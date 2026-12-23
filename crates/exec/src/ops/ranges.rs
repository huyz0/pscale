//! A long sort in steps that several threads take: chunks of the rows are
//! sorted by the `u64` of their first key, of one unit in all, then the keys are cut into ranges,
//! and each range is merged from all chunks. Ranges end between different
//! `u64`s, so the rows of one are told apart without looking at another.
//! The order is the one that [`sort_rows`](super::order::sort_rows) gives.

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use super::Context;
use super::crew::{Shared, Steps, Watch, take};
use super::order::{Key, Normal, Pair, Sizes, normalized_part, push_run, push_sorted};
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::plan::SortKey;

/// Rows in a chunk, and about as many in a range: half a millisecond.
pub(super) const CHUNK: usize = 16 << 10;
/// The fewest chunks worth it.
const LEAST: usize = 4;
/// How many keys of a chunk are looked at to cut the ranges.
const SAMPLES: usize = 64;

/// Bytes a row takes while it is sorted: its pair in a chunk and in a range,
/// and its number in the range and in the whole order.
pub(super) const BYTES_PER_ROW: usize = 2 * size_of::<Pair>() + 2 * 4;

/// Rows with their sort keys, and each key's column among them.
pub(super) struct Rows {
    pub(super) columns: Vec<Column>,
    pub(super) keys: Arc<[SortKey]>,
    pub(super) key_at: Arc<[usize]>,
    pub(super) len: usize,
    /// Rows in a chunk: [`CHUNK`].
    pub(super) chunk: usize,
}

impl Rows {
    pub(super) fn keys(&self) -> Vec<Key<'_>> {
        let columns = self.key_at.iter().map(|&j| &self.columns[j]);
        columns.zip(&*self.keys).collect()
    }

    fn first(&self) -> &Column {
        &self.columns[self.key_at[0]]
    }

    /// The rows of chunk `i`.
    fn chunk(&self, i: usize) -> Range<usize> {
        i * self.chunk..((i + 1) * self.chunk).min(self.len)
    }

    /// Whether sorting them is worth other threads' help.
    pub(super) fn is_long(&self) -> bool {
        self.len >= LEAST * self.chunk && !self.keys.is_empty()
    }
}

/// What one step leaves, taken when all are done.
struct Slot<T>(Mutex<T>);

impl<T: Default> Slot<T> {
    fn some(n: usize) -> Vec<Slot<T>> {
        (0..n).map(|_| Slot(Mutex::default())).collect()
    }

    fn set(&self, value: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = value;
    }

    fn into(self) -> T {
        self.0.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A chunk's rows in order, and those whose first key is null.
struct Chunk {
    normal: Normal,
    pairs: Vec<Pair>,
    nulls: Vec<u32>,
}

impl Default for Chunk {
    fn default() -> Self {
        Chunk {
            normal: Normal::None,
            pairs: Vec::new(),
            nulls: Vec::new(),
        }
    }
}

/// The sizes of the numerics in each chunk.
struct Measured {
    rows: Rows,
    chunks: Vec<Slot<Sizes>>,
}

impl Steps for Measured {
    fn count(&self) -> usize {
        self.chunks.len()
    }

    fn step(&self, i: usize) {
        let first = self.rows.first();
        if let Values::Numeric(v) = &first.values {
            let valid = self.rows.chunk(i).filter(|&r| first.is_valid(r));
            self.chunks[i].set(Sizes::of(v, valid));
        }
    }
}

struct Chunks {
    rows: Rows,
    sizes: Sizes,
    chunks: Vec<Slot<Chunk>>,
}

impl Steps for Chunks {
    fn count(&self) -> usize {
        self.chunks.len()
    }

    fn step(&self, i: usize) {
        let first = self.rows.first();
        let rows = self.rows.chunk(i).map(|r| r as u32);
        let (valid, nulls) = rows.partition::<Vec<u32>, _>(|&r| first.is_valid(r as usize));
        let mut pairs = Vec::with_capacity(valid.len());
        let down = self.rows.keys[0].descending;
        let normal = normalized_part(first, self.rows.len, down, &mut pairs, &valid, self.sizes);
        pairs.sort_unstable();
        self.chunks[i].set(Chunk {
            normal,
            pairs,
            nulls,
        });
    }
}

struct Ranges {
    rows: Rows,
    chunks: Vec<Vec<Pair>>,
    /// Where each range but the last ends, rising.
    ends: Vec<u64>,
    /// Which keys tell rows apart whose `u64` is one.
    ties: usize,
    orders: Vec<Slot<Vec<u32>>>,
}

impl Steps for Ranges {
    fn count(&self) -> usize {
        self.orders.len()
    }

    fn step(&self, i: usize) {
        let from = i.checked_sub(1).map(|p| self.ends[p]);
        let to = self.ends.get(i);
        let parts = self.chunks.iter().map(|c| {
            let at = |end: u64| c.partition_point(|p| p.0 < end);
            &c[from.map_or(0, at)..to.map_or(c.len(), |&e| at(e))]
        });
        let mut pairs = parts.collect::<Vec<_>>().concat();
        // A stable sort finds the runs that are sorted, and merges them.
        pairs.sort();
        let mut order = Vec::with_capacity(pairs.len());
        push_sorted(&mut order, &pairs, &self.rows.keys()[self.ties..]);
        self.orders[i].set(order);
    }
}

/// Where to cut the sorted `chunks` into ranges of about `each` rows.
fn cuts(chunks: &[Vec<Pair>], each: usize) -> Vec<u64> {
    let step = (each / SAMPLES).max(1);
    let some = chunks.iter().flat_map(|c| c.iter().step_by(step));
    let mut keys: Vec<u64> = some.map(|p| p.0).collect();
    keys.sort_unstable();
    let mut ends: Vec<u64> = keys.into_iter().step_by(each / step).skip(1).collect();
    ends.dedup();
    ends
}

/// The rows, and their numbers in sorted order; no order if the first key has
/// no `u64`, and one thread is to compare them.
pub(super) fn sort(
    rows: Rows,
    shared: &Shared,
    watch: &mut Watch,
    cx: &Context<'_>,
) -> Result<(Rows, Option<Vec<u32>>)> {
    let none = Sizes::default();
    if normalized_part(rows.first(), rows.len, false, &mut Vec::new(), &[], none) == Normal::None {
        return Ok((rows, None));
    }
    let count = rows.len.div_ceil(rows.chunk);
    let (rows, sizes) = if matches!(rows.first().values, Values::Numeric(_)) {
        let chunks = Slot::some(count);
        let Measured { rows, chunks } = take(Measured { rows, chunks }, shared, watch, cx)?;
        let sizes = chunks.into_iter().map(Slot::into);
        (rows, sizes.fold(none, Sizes::and))
    } else {
        (rows, none)
    };
    let chunks = Slot::some(count);
    let all = Chunks {
        rows,
        sizes,
        chunks,
    };
    let Chunks { rows, chunks, .. } = take(all, shared, watch, cx)?;
    let chunks: Vec<Chunk> = chunks.into_iter().map(Slot::into).collect();
    let whole = chunks.iter().all(|c| c.normal == Normal::Whole);
    let nulls: Vec<u32> = chunks.iter().flat_map(|c| &c.nulls).copied().collect();
    let chunks: Vec<Vec<Pair>> = chunks.into_iter().map(|c| c.pairs).collect();
    let ends = cuts(&chunks, rows.chunk);
    let ranges = Ranges {
        orders: Slot::some(ends.len() + 1),
        ties: usize::from(whole),
        rows,
        chunks,
        ends,
    };
    let Ranges { rows, orders, .. } = take(ranges, shared, watch, cx)?;
    let mut order = Vec::with_capacity(rows.len);
    let keys = rows.keys();
    if rows.keys[0].nulls_first {
        push_run(&mut order, &nulls, &keys[1..]);
    }
    for part in orders {
        order.extend(part.into());
    }
    if !rows.keys[0].nulls_first {
        push_run(&mut order, &nulls, &keys[1..]);
    }
    drop(keys);
    Ok((rows, Some(order)))
}

#[cfg(test)]
#[path = "ranges_tests.rs"]
mod tests;
