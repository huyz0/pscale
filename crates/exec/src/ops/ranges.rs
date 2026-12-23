//! A long sort in steps that several threads take: chunks of the rows are
//! sorted, then their order is cut into ranges, and each range is merged
//! from all chunks. Rows are compared by the `u64` of their first key, of
//! one unit in all chunks, then by what it leaves open, then by number: no
//! two are equal, so a range ends anywhere, however many rows have one key.
//! The order is the one that [`sort_rows`](super::order::sort_rows) gives.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use super::Context;
use super::crew::{Shared, Steps, Watch, take};
use super::order::{Key, Normal, Pair, Sizes, compare_rows, normalized_part};
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::plan::SortKey;

/// Rows in a chunk, and about as many in a range: half a millisecond.
pub(super) const CHUNK: usize = 16 << 10;
/// The fewest chunks worth it.
const LEAST: usize = 4;
/// How many rows of a chunk are looked at to cut the ranges, at least.
const SAMPLES: usize = 64;
/// Rows that may come to a range unseen, in chunks.
const MOST: usize = 4;

/// The most bytes a row takes while it is sorted: its pair in a chunk, in a
/// range and in what merging that takes besides, and its number in the range
/// and in the whole order.
pub(super) const BYTES_PER_ROW: usize = 3 * size_of::<Pair>() + 2 * 4;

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

/// A chunk's rows in order: those with a first key, and those where it is null.
#[derive(Default)]
struct Chunk {
    pairs: Vec<Pair>,
    nulls: Vec<Pair>,
    /// The `u64`s say when two first keys are equal.
    whole: bool,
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
        let (first, keys) = (self.rows.first(), self.rows.keys());
        let rows = self.rows.chunk(i).map(|r| r as u32);
        let (valid, nulls) = rows.partition::<Vec<u32>, _>(|&r| first.is_valid(r as usize));
        let mut pairs = Vec::with_capacity(valid.len());
        let down = self.rows.keys[0].descending;
        let normal = normalized_part(first, self.rows.len, down, &mut pairs, &valid, self.sizes);
        if normal == Normal::None {
            pairs.extend(valid.iter().map(|&r| (0, r)));
        }
        pairs.sort_unstable();
        let whole = normal == Normal::Whole;
        let mut nulls: Vec<Pair> = nulls.into_iter().map(|r| (0, r)).collect();
        sort_ties(&mut pairs, &keys[usize::from(whole)..]);
        sort_ties(&mut nulls, &keys[1..]);
        self.chunks[i].set(Chunk {
            pairs,
            nulls,
            whole,
        });
    }
}

/// Sorts those of one `u64` on the keys that tell them apart, stably.
fn sort_ties(pairs: &mut [Pair], ties: &[Key<'_>]) {
    if ties.is_empty() {
        return;
    }
    for run in pairs.chunk_by_mut(|a, b| a.0 == b.0) {
        if run.len() > 1 {
            run.sort_by(|a, b| compare_rows(ties, a.1 as usize, b.1 as usize));
        }
    }
}

/// The place of row `a` before or after `b`: they are one row if equal.
fn compare(ties: &[Key<'_>], a: Pair, b: Pair) -> Ordering {
    let last = || compare_rows(ties, a.1 as usize, b.1 as usize).then(a.1.cmp(&b.1));
    a.0.cmp(&b.0).then_with(last)
}

/// Rows sorted in chunks, and where their whole order is cut.
struct Runs {
    chunks: Vec<Vec<Pair>>,
    /// The first of the keys that tell rows apart whose `u64` is one.
    ties: usize,
    /// The last row of each range but the last.
    ends: Vec<Pair>,
}

impl Runs {
    /// `chunks` cut into ranges of about `each` rows, and at most `1 + MOST`
    /// times as many.
    fn cut(chunks: Vec<Vec<Pair>>, ties: usize, keys: &[Key<'_>], each: usize) -> Runs {
        // Between two rows looked at, each chunk has less than a step that is not:
        // of many chunks, more are looked at. They start at different places, as
        // chunks that look alike would have their ends in the same ones.
        let n = chunks.len().max(1);
        let step = (each / SAMPLES).min(MOST * each / n).max(1);
        let some = chunks.iter().enumerate();
        let some = some.flat_map(|(i, c)| c.iter().skip(i * step / n).step_by(step));
        let mut some: Vec<Pair> = some.copied().collect();
        some.sort_unstable_by(|&a, &b| compare(&keys[ties..], a, b));
        let ends = some.into_iter().step_by(each / step).skip(1).collect();
        Runs { chunks, ties, ends }
    }

    fn len(&self) -> usize {
        self.ends.len() + 1
    }

    /// The numbers of range `i`'s rows, in order.
    fn merge(&self, i: usize, keys: &[Key<'_>]) -> Vec<u32> {
        let ties = &keys[self.ties..];
        let from = i.checked_sub(1).map(|p| self.ends[p]);
        let to = self.ends.get(i);
        let parts = self.chunks.iter().map(|c| {
            let at = |end: Pair| c.partition_point(|&p| compare(ties, p, end).is_le());
            &c[from.map_or(0, at)..to.map_or(c.len(), |&e| at(e))]
        });
        let mut pairs = parts.collect::<Vec<_>>().concat();
        // A stable sort finds the runs that are sorted, and merges them.
        if ties.is_empty() {
            pairs.sort();
        } else {
            pairs.sort_by(|&a, &b| compare(ties, a, b));
        }
        pairs.into_iter().map(|p| p.1).collect()
    }
}

struct Ranges {
    rows: Rows,
    /// One after the other in the answer.
    runs: [Runs; 2],
    orders: Vec<Slot<Vec<u32>>>,
}

impl Steps for Ranges {
    fn count(&self) -> usize {
        self.orders.len()
    }

    fn step(&self, i: usize) {
        let [a, b] = &self.runs;
        let keys = self.rows.keys();
        self.orders[i].set(match i.checked_sub(a.len()) {
            None => a.merge(i, &keys),
            Some(i) => b.merge(i, &keys),
        });
    }
}

/// The rows, and their numbers in sorted order.
pub(super) fn sort(
    rows: Rows,
    shared: &Shared,
    watch: &mut Watch,
    cx: &Context<'_>,
) -> Result<(Rows, Vec<u32>)> {
    let count = rows.len.div_ceil(rows.chunk);
    let (rows, sizes) = if matches!(rows.first().values, Values::Numeric(_)) {
        let chunks = Slot::some(count);
        let Measured { rows, chunks } = take(Measured { rows, chunks }, shared, watch, cx)?;
        let sizes = chunks.into_iter().map(Slot::into);
        (rows, sizes.fold(Sizes::default(), Sizes::and))
    } else {
        (rows, Sizes::default())
    };
    let chunks = Slot::some(count);
    let all = Chunks {
        rows,
        sizes,
        chunks,
    };
    let Chunks { rows, chunks, .. } = take(all, shared, watch, cx)?;
    let chunks: Vec<Chunk> = chunks.into_iter().map(Slot::into).collect();
    let ties = usize::from(chunks.iter().all(|c| c.whole));
    let (pairs, nulls) = chunks.into_iter().map(|c| (c.pairs, c.nulls)).unzip();
    let keys = rows.keys();
    let mut runs = [(pairs, ties), (nulls, 1)]
        .map(|(chunks, ties)| Runs::cut(chunks, ties, &keys, rows.chunk));
    drop(keys);
    if rows.keys[0].nulls_first {
        runs.reverse();
    }
    let orders = Slot::some(runs.iter().map(Runs::len).sum());
    let Ranges { rows, orders, .. } = take(Ranges { rows, runs, orders }, shared, watch, cx)?;
    let mut order = Vec::with_capacity(rows.len);
    for part in orders {
        order.extend(part.into());
    }
    Ok((rows, order))
}

#[cfg(test)]
#[path = "ranges_tests.rs"]
mod tests;
