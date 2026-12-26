//! What a transaction has written and not committed.

mod count;
mod runs;
mod tail;

use std::collections::BTreeMap;

use super::{is_after, is_before};
use crate::Write;
use crate::keys::KeyId;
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
    /// Long parts of the log that are in key order by themselves, each write its key's first: a table that is
    /// filled, an index that is built.
    runs: Runs,
    /// The writes from here on are such a part, the last one, however short.
    tail: usize,
    /// Each key's newest write among the first [`WriteSet::ordered`] but for the runs', since a range was first
    /// asked for that needs it.
    order: Option<BTreeMap<Box<[u8]>, u32>>,
    ordered: usize,
    /// Whether [`WriteSet::put_fresh`] was used.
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
        u32::try_from(self.log.len()).expect("a write set below 4 GiB")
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
        let parts = self.runs.iter().chain([(self.tail, self.log.len())]);
        parts.into_iter().find_map(|(from, to)| {
            let part = &self.log[from..to];
            let (first, last) = (part.first()?, part.last()?);
            if *key < *first.write.0 || *key > *last.write.0 {
                return None;
            }
            let at = part.binary_search_by(|l| (*l.write.0).cmp(key)).ok()?;
            part[at].key.is_none().then_some((from + at) as u32)
        })
    }

    /// The write that is newest among the first `mark`, of the key whose newest is at `at`:
    /// `Some(None)` is a delete.
    pub(crate) fn get_at(&self, at: u32, mark: usize) -> Option<Option<&[u8]>> {
        let i = self.below(at, mark)?;
        Some(self.log[i].write.1.as_deref())
    }

    /// The write of the key of write `at` that is newest among the first `mark`.
    fn below(&self, mut at: u32, mark: usize) -> Option<usize> {
        while at != NONE && at as usize >= mark {
            at = self.log[at as usize].prev;
        }
        (at != NONE).then_some(at as usize)
    }

    /// The lowest key written.
    pub(crate) fn first_key(&self) -> Option<&[u8]> {
        let keys = self.log.iter().map(|l| &*l.write.0);
        // The first is the lowest, if they rise.
        keys.take(if self.tail == 0 { 1 } else { usize::MAX }).min()
    }

    /// The place of the key of each write that has one.
    pub(crate) fn keys(&self) -> impl Iterator<Item = KeyId> + '_ {
        self.log.iter().filter_map(|l| l.key)
    }

    pub(crate) fn len(&self) -> usize {
        self.log.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.log.is_empty()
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
            let part = (from as u32..).zip(&self.log[from..to.max(from)]);
            order.extend(part.map(|(at, l)| (l.write.0.clone(), at)));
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
        while self.log.len() > len {
            let Some(l) = self.log.pop() else {
                break;
            };
            self.bytes -= write_bytes(&l.write);
            if let Some(key) = l.key {
                // A write that only the writes know is not to be known of from now on either.
                let known = |at: &u32| *at != NONE && self.log[*at as usize].key.is_some();
                dropped(key, Some(l.prev).filter(known));
            }
        }
        (self.order, self.ordered) = (None, 0);
        self.tail = self.tail.min(len);
        self.runs.truncate(len);
    }

    /// The final write per key, in key order.
    pub(crate) fn into_writes(self) -> Vec<Write> {
        let WriteSet { mut log, tail, .. } = self;
        if tail == 0 {
            return log.into_iter().map(|l| l.write).collect();
        }
        for i in 0..log.len() {
            let prev = log[i].prev;
            if prev != NONE {
                log[prev as usize].prev = OVERWRITTEN;
            }
        }
        log.retain(|l| l.prev != OVERWRITTEN);
        let mut all: Vec<Write> = log.into_iter().map(|l| l.write).collect();
        // Stable, since that goes on from what is in order.
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

#[cfg(test)]
mod tests;
