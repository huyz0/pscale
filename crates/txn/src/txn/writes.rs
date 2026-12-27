//! What a transaction has written and not committed.

mod count;
mod runs;
mod tail;

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

use pscale_bucket::Sheet;

use super::{is_after, is_before};
use crate::filled::Row;
use crate::keys::KeyId;
use crate::{Filled, Write};
use runs::Runs;

/// Bytes charged per buffered write on top of key and value.
pub(crate) const WRITE_OVERHEAD: usize = 32;

/// No write.
const NONE: u32 = u32::MAX;
/// In place of the write before, once every write was looked at: a later one of the key came.
const OVERWRITTEN: u32 = u32::MAX - 1;

/// One buffered write, its key's place among those in use, and the key's write before it.
#[derive(Debug)]
struct Logged {
    write: Write,
    /// None for a key that only the writes know.
    key: Option<KeyId>,
    prev: u32,
    /// How many writes came before it, those in sheets among them.
    at: u32,
}

/// Writes in order, so a savepoint is a length to truncate to and a statement's view of its own
/// transaction is a length to read below. Where each key's newest write is, [`Keys`] knows, or for keys that
/// nobody else can have to do with ([`WriteSet::put_fresh`]) the writes themselves; what is here in key order
/// is only made once a range is asked for.
///
/// [`Keys`]: crate::keys::Keys
#[derive(Debug, Default)]
pub(crate) struct WriteSet {
    log: Vec<Logged>,
    /// Writes that came in whole sheets. Their places among all writes are left out in the log.
    filled: Filled,
    /// Long parts of the log that are in key order by themselves, each write its key's first: a table that is
    /// filled, an index that is built.
    runs: Runs,
    /// The writes from here on are such a part, the last one, however short.
    tail: usize,
    /// Each key's newest write among the first [`WriteSet::ordered`] but for the runs', since a range was first
    /// asked for that needs it.
    order: Option<BTreeMap<Box<[u8]>, u32>>,
    ordered: usize,
    /// Whether [`WriteSet::put_fresh`] or [`WriteSet::put_sheet`] was used.
    has_fresh: bool,
    bytes: usize,
}

/// The fewest writes of a run.
const RUN: usize = 64;

fn write_bytes((key, value): &Write) -> usize {
    WRITE_OVERHEAD + key.len() + value.as_ref().map_or(0, |v| v.len())
}

impl WriteSet {
    /// Where the next write goes.
    pub(crate) fn next(&self) -> u32 {
        u32::try_from(self.len()).expect("a write set below 4 GiB")
    }

    /// Where write `at` is in the log; none if a sheet has it.
    #[inline]
    fn place(&self, at: u32) -> Option<usize> {
        if self.filled.is_empty() {
            return Some(at as usize);
        }
        self.log.binary_search_by_key(&at, |l| l.at).ok()
    }

    /// How much of the log is among the first `mark` writes.
    #[inline]
    fn logged(&self, mark: usize) -> usize {
        match self.filled.is_empty() {
            true => mark.min(self.log.len()),
            false => self.log.partition_point(|l| (l.at as usize) < mark),
        }
    }

    /// Write `at`, and where the write of its key before it is.
    #[inline]
    fn write(&self, at: u32) -> Option<(Row<'_>, u32)> {
        match self.place(at) {
            Some(i) => {
                let l = self.log.get(i)?;
                Some(((&l.write.0, l.write.1.as_deref()), l.prev))
            }
            None => self.filled.row(at).map(|row| (row, NONE)),
        }
    }

    /// Whether [`WriteSet::put_sheet`] takes one that starts with `first`.
    pub(crate) fn has_room(&self, first: &[u8]) -> bool {
        self.filled.has_room(first)
    }

    /// Adds the first writes of keys that nobody else can have to do with before the commit, all at once.
    /// [`WriteSet::fresh`] finds them.
    pub(crate) fn put_sheet(&mut self, sheet: &Arc<Sheet>) {
        self.bytes += sheet.len() * WRITE_OVERHEAD + sheet.content();
        self.filled.push(self.next(), Arc::clone(sheet));
        self.has_fresh = true;
    }

    /// Whether there may be a key in a range that only the writes know. No key is looked at but the ends
    /// of what came in order.
    pub(crate) fn may_have_fresh(&self, (start, end): (Bound<&[u8]>, Bound<&[u8]>)) -> bool {
        let meets = |(from, to): (usize, usize)| {
            let part = &self.log[from..to];
            let (first, last) = (part.first(), part.last());
            let ends = first.zip(last);
            ends.is_some_and(|(a, b)| !is_after(&a.write.0, end) && !is_before(&b.write.0, start))
        };
        let mut parts = self.runs.iter().chain([(self.tail, self.log.len())]);
        self.has_fresh && (parts.any(meets) || self.filled.meets(start, end))
    }

    /// What came in whole sheets.
    #[cfg(test)]
    pub(crate) fn filled(&self) -> &Filled {
        &self.filled
    }

    /// Adds a write of `key`, whose place is `id` and whose newest write so far is at `prev`.
    pub(crate) fn put(&mut self, id: KeyId, prev: Option<u32>, key: &[u8], value: Option<&[u8]>) {
        self.add(Some(id), prev, key, value);
    }

    /// Adds the first write of a key that nobody else can have to do with before the commit, and says whether it
    /// did: only one that goes on from the last such one, and few times another. [`WriteSet::fresh`] finds it.
    pub(crate) fn put_fresh(&mut self, key: &[u8], value: &[u8]) -> bool {
        let last = self.log[self.tail..].last();
        let goes_on = last.is_some_and(|l| l.key.is_none() && *l.write.0 < *key);
        let fits = goes_on || self.runs.has_room();
        if fits {
            self.has_fresh = true;
            self.add(None, None, key, Some(value));
        }
        fits
    }

    /// Whether `key` lies behind the last write's.
    #[inline]
    fn goes_on(&self, key: &[u8]) -> bool {
        self.log[self.tail..]
            .last()
            .is_none_or(|l| *l.write.0 < *key)
    }

    #[inline]
    fn add(&mut self, id: Option<KeyId>, prev: Option<u32>, key: &[u8], value: Option<&[u8]>) {
        if prev.is_some() || !self.goes_on(key) {
            self.end_tail();
        }
        let write = (Box::from(key), value.map(Box::from));
        self.bytes += write_bytes(&write);
        self.log.push(Logged {
            write,
            key: id,
            prev: prev.unwrap_or(NONE),
            at: self.next(),
        });
        if prev.is_some() {
            self.end_tail();
        }
    }

    /// Starts another tail behind the writes so far. The last one is a run if it is long, or if only
    /// the writes know a key of it.
    fn end_tail(&mut self) {
        let (from, to) = (self.tail, self.log.len());
        let is_fresh = |l: &Logged| l.key.is_none();
        let was_ordered = self.is_ordered();
        self.tail = to;
        let long = to - from >= RUN && self.runs.has_room();
        if long || self.log[from..to].iter().any(is_fresh) {
            self.runs.push(from, to);
            if was_ordered {
                self.ordered = to;
            }
        } else if was_ordered && self.order.is_some() {
            // Few: whoever reads by turns with its writes goes on without a look at all of them.
            self.put_in_order();
        }
    }

    /// Whether there may be keys that only the writes know.
    pub(crate) fn has_fresh(&self) -> bool {
        self.has_fresh
    }

    /// Where the write of a key is that only the writes know, if there is one.
    #[inline]
    pub(crate) fn fresh(&self, key: &[u8]) -> Option<u32> {
        if !self.has_fresh {
            return None;
        }
        if let Some(at) = self.filled.find(key) {
            return Some(at);
        }
        let parts = self.runs.iter().chain([(self.tail, self.log.len())]);
        parts.into_iter().find_map(|(from, to)| {
            let part = &self.log[from..to];
            let (first, last) = (part.first()?, part.last()?);
            if *key < *first.write.0 || *key > *last.write.0 {
                return None;
            }
            let at = part.binary_search_by(|l| (*l.write.0).cmp(key)).ok()?;
            part[at].key.is_none().then_some(part[at].at)
        })
    }

    /// The write that is newest among the first `mark`, of the key whose newest is at `at`:
    /// `Some(None)` is a delete.
    pub(crate) fn get_at(&self, at: u32, mark: usize) -> Option<Option<&[u8]>> {
        Some(self.below(at, mark)?.1)
    }

    /// The write of the key of write `at` that is newest among the first `mark`.
    fn below(&self, mut at: u32, mark: usize) -> Option<Row<'_>> {
        while at != NONE {
            let (row, prev) = self.write(at)?;
            if (at as usize) < mark {
                return Some(row);
            }
            at = prev;
        }
        None
    }

    /// The lowest key written.
    pub(crate) fn first_key(&self) -> Option<&[u8]> {
        let keys = self.log.iter().map(|l| &*l.write.0);
        // The first is the lowest, if they rise.
        let keys = keys.take(if self.tail == 0 { 1 } else { usize::MAX });
        keys.chain(self.filled.first_key()).min()
    }

    /// The place of the key of each write that has one.
    pub(crate) fn keys(&self) -> impl Iterator<Item = KeyId> + '_ {
        self.log.iter().filter_map(|l| l.key)
    }

    pub(crate) fn len(&self) -> usize {
        self.log.len() + self.filled.rows()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether [`WriteSet::range`] can answer.
    pub(crate) fn is_ordered(&self) -> bool {
        self.ordered == self.tail
    }

    /// Makes [`WriteSet::range`] answer from now on.
    pub(crate) fn put_in_order(&mut self) {
        if self.is_ordered() {
            return;
        }
        let order = self.order.get_or_insert_default();
        let mut add = |from: usize, to: usize| {
            let part = &self.log[from..to.max(from)];
            order.extend(part.iter().map(|l| (l.write.0.clone(), l.at)));
        };
        let mut at = self.ordered;
        for (from, to) in self.runs.from(at) {
            add(at, from);
            at = to;
        }
        add(at, self.tail);
        self.ordered = self.tail;
    }

    /// Drops the writes after the first `len`, newest first, telling `dropped` each one's key and
    /// where the key's write before it is, unless [`WriteSet::fresh`] says that.
    pub(crate) fn truncate(&mut self, len: usize, mut dropped: impl FnMut(KeyId, Option<u32>)) {
        while let Some(l) = self.log.pop_if(|l| l.at as usize >= len) {
            self.bytes -= write_bytes(&l.write);
            if let Some(key) = l.key {
                // A write that only the writes know is not to be known of from now on either.
                let known = |at: &u32| {
                    let at = Some(*at).filter(|at| *at != NONE);
                    let before = at.and_then(|at| self.place(at));
                    before.is_some_and(|i| self.log[i].key.is_some())
                };
                dropped(key, Some(l.prev).filter(known));
            }
        }
        let (rows, bytes) = self.filled.truncate(len);
        self.bytes -= rows * WRITE_OVERHEAD + bytes;
        (self.order, self.ordered) = (None, 0);
        self.tail = self.tail.min(self.log.len());
        self.runs.truncate(self.log.len());
    }

    /// The final write per key, in key order, and the sheets that are final as they are.
    pub(crate) fn into_writes(mut self) -> (Vec<Write>, Filled) {
        let mut gone = Vec::new();
        for i in 0..self.log.len() {
            let prev = self.log[i].prev;
            if prev == NONE {
                continue;
            }
            match self.place(prev) {
                Some(before) => self.log[before].prev = OVERWRITTEN,
                None => gone.push(prev),
            }
        }
        let WriteSet {
            mut log,
            mut filled,
            tail,
            ..
        } = self;
        if tail == 0 && gone.is_empty() {
            let writes = log.into_iter().map(|l| l.write);
            return (writes.collect(), filled);
        }
        log.retain(|l| l.prev != OVERWRITTEN);
        let mut all: Vec<Write> = log.into_iter().map(|l| l.write).collect();
        if !gone.is_empty() {
            gone.sort_unstable();
            filled.take_out(&gone, |k, v| all.push((k.into(), Some(v.into()))));
        }
        // Stable, since that goes on from what is in order.
        all.sort_by(|a, b| a.0.cmp(&b.0));
        (all, filled)
    }
}

#[cfg(test)]
mod tests;
