//! One open transaction: its snapshot, buffered writes and savepoints.

mod count;
mod tail;

use std::collections::BTreeMap;
use std::ops::Bound;

use pscale_clock::Timestamp;

use crate::keys::KeyId;
use crate::{BeginOptions, CommitRecord, LockMode, Prepare, Reads, Write};

/// Bytes charged per buffered write on top of key and value.
pub(crate) const WRITE_OVERHEAD: usize = 32;

#[derive(Debug)]
pub(crate) enum State {
    Active,
    /// Failed: only a rollback is accepted.
    Failed,
    /// The record is in the log, not yet durable.
    Committing(CommitRecord),
    /// The prepare is in the log, not yet durable.
    Preparing(Box<Prepare>),
    /// The prepare is the log's entry at this index: only its outcome ends it.
    Prepared(Box<Prepare>, u64),
    /// Committed and applied, not to be shown before every clock is past `ts`.
    Settling(Box<Settling>),
}

/// See [`State::Settling`].
#[derive(Debug)]
pub(crate) struct Settling {
    pub(crate) ts: Timestamp,
    pub(crate) writes: Vec<Write>,
    /// A one-group commit, whose client is answered then.
    pub(crate) answer: bool,
}

impl State {
    /// Whether the session may still end it.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, State::Active | State::Failed)
    }

    /// The writes given to the log, in key order, and the timestamp they will have at the
    /// least.
    pub(crate) fn logged(&self) -> Option<(Timestamp, &[Write])> {
        match self {
            State::Active | State::Failed => None,
            State::Committing(r) => Some((r.commit_ts, &r.writes)),
            State::Preparing(p) | State::Prepared(p, _) => Some((p.ts, &p.writes)),
            State::Settling(s) => Some((s.ts, &s.writes)),
        }
    }

    /// The prepare of a transaction over several groups.
    pub(crate) fn prepare(&self) -> Option<&Prepare> {
        match self {
            State::Preparing(p) | State::Prepared(p, _) => Some(p),
            _ => None,
        }
    }
}

/// No write.
const NONE: u32 = u32::MAX;
/// In place of the write before, once every write was looked at: a later one of the key came.
const OVERWRITTEN: u32 = u32::MAX - 1;

/// One buffered write, its key's place among those in use, and the key's write before it.
#[derive(Debug)]
struct Logged {
    write: Write,
    key: KeyId,
    prev: u32,
}

/// Writes in order, so a savepoint is a length to truncate to and a statement's view of its own
/// transaction is a length to read below. Where each key's newest write is, [`Keys`] knows; what
/// is here in key order is only made once a range is asked for.
///
/// [`Keys`]: crate::keys::Keys
#[derive(Debug)]
pub(crate) struct WriteSet {
    log: Vec<Logged>,
    /// Every key is above the one written before it: the log is in key order by itself.
    rising: bool,
    /// Each key's newest write, for a log that is not, since a range was first asked for.
    order: Option<BTreeMap<Box<[u8]>, u32>>,
    bytes: usize,
}

impl Default for WriteSet {
    fn default() -> Self {
        WriteSet {
            log: Vec::new(),
            rising: true,
            order: None,
            bytes: 0,
        }
    }
}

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
        let at = self.next();
        self.rising = self.rising && self.log.last().is_none_or(|l| *l.write.0 < *key);
        if let Some(order) = &mut self.order {
            order.insert(Box::from(key), at);
        }
        let write = (Box::from(key), value.map(Box::from));
        self.bytes += write_bytes(&write);
        self.log.push(Logged {
            write,
            key: id,
            prev: prev.unwrap_or(NONE),
        });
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
        keys.take(if self.rising { 1 } else { usize::MAX }).min()
    }

    /// The place of the key of each write.
    pub(crate) fn keys(&self) -> impl Iterator<Item = KeyId> + '_ {
        self.log.iter().map(|l| l.key)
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
        self.rising || self.order.is_some()
    }

    /// Makes [`WriteSet::range`] answer from now on.
    pub(crate) fn put_in_order(&mut self) {
        if !self.is_ordered() {
            let all = (0..).zip(&self.log);
            self.order = Some(all.map(|(i, l)| (l.write.0.clone(), i)).collect());
        }
    }

    /// Keys written, in key order, with their latest value among the first `mark` writes. The
    /// writes must be in order ([`WriteSet::put_in_order`]).
    pub(crate) fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mark: usize,
    ) -> impl Iterator<Item = (&'a [u8], Option<&'a [u8]>)> + 'a {
        debug_assert!(self.is_ordered(), "nobody put the writes in order");
        let (start, end) = crate::engine::bounds_or_empty(start, end);
        let rising = match &self.order {
            Some(_) => &[][..],
            None => {
                let seen = &self.log[..mark.min(self.log.len())];
                let from = seen.partition_point(|l| is_before(&l.write.0, start));
                let to = seen.partition_point(|l| !is_after(&l.write.0, end));
                &seen[from..to.max(from)]
            }
        };
        let order = self.order.as_ref();
        let ordered = order.map(|o| o.range::<[u8], _>((start, end)));
        let ordered = ordered.into_iter().flatten();
        let ordered = ordered.filter_map(move |(_, &at)| Some(&self.log[self.below(at, mark)?]));
        rising
            .iter()
            .chain(ordered)
            .map(|l| (&*l.write.0, l.write.1.as_deref()))
    }

    /// Whether `finds` says so of a write in the range that is its key's newest among the first writes, as many as
    /// one of `marks` says. These rise. The writes must be in order ([`WriteSet::put_in_order`]).
    fn any_kept(
        &self,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        marks: &[usize],
        mut finds: impl FnMut(Option<&[u8]>) -> bool,
    ) -> bool {
        let Some(order) = &self.order else {
            // Each key is written once.
            let mut within = self.range(start, end, usize::MAX);
            return within.any(|(_, row)| finds(row));
        };
        let range = crate::engine::bounds_or_empty(start, end);
        for (_, &newest) in order.range::<[u8], _>(range) {
            let (mut at, mut later) = (newest, usize::MAX);
            while at != NONE {
                let Logged { write, prev, .. } = &self.log[at as usize];
                // A mark from just after it to just before the later one.
                let mark = marks.partition_point(|m| *m <= at as usize);
                let is_kept = marks.get(mark).is_some_and(|m| *m <= later);
                if is_kept && finds(write.1.as_deref()) {
                    return true;
                }
                (at, later) = (*prev, at as usize);
            }
        }
        false
    }

    /// Drops the writes after the first `len`, newest first, telling `dropped` each one's key and
    /// where the key's write before it is.
    pub(crate) fn truncate(&mut self, len: usize, mut dropped: impl FnMut(KeyId, Option<u32>)) {
        while self.log.len() > len {
            let Some(l) = self.log.pop() else {
                break;
            };
            self.bytes -= write_bytes(&l.write);
            dropped(l.key, (l.prev != NONE).then_some(l.prev));
        }
        self.order = None;
    }

    /// The final write per key, in key order.
    pub(crate) fn into_writes(self) -> Vec<Write> {
        let WriteSet {
            mut log, rising, ..
        } = self;
        if rising {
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
        all.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

fn is_before(key: &[u8], start: Bound<&[u8]>) -> bool {
    match start {
        Bound::Included(s) => key < s,
        Bound::Excluded(s) => key <= s,
        Bound::Unbounded => false,
    }
}

fn is_after(key: &[u8], end: Bound<&[u8]>) -> bool {
    match end {
        Bound::Included(e) => key > e,
        Bound::Excluded(e) => key >= e,
        Bound::Unbounded => false,
    }
}

/// A row given another key, or none: deleted, before another row took its key. The writes before
/// the note, its old key and its new one.
pub(crate) type Move = (usize, Box<[u8]>, Option<Box<[u8]>>);

#[derive(Debug)]
pub(crate) struct Txn {
    pub(crate) opts: BeginOptions,
    pub(crate) state: State,
    /// RR and SERIALIZABLE: taken at the first statement; RC: per statement.
    pub(crate) snapshot: Option<Timestamp>,
    pub(crate) writes: WriteSet,
    /// Current savepoint depth; locks remember the depth they were taken at.
    pub(crate) depth: u32,
    /// (depth the savepoint opened, writes before it)
    pub(crate) savepoints: Vec<(u32, usize)>,
    /// The keys it locks or writes, each once.
    pub(crate) touched: Vec<KeyId>,
    /// Bytes charged for row locks, against `max_write_bytes` with the writes.
    pub(crate) lock_bytes: usize,
    /// Its bytes counted in the engine's total.
    pub(crate) charged: usize,
    pub(crate) waiting: Option<Waiting>,
    /// Rows this transaction gave another key, or took theirs from.
    pub(crate) moves: Vec<Move>,
    /// What it read, at SERIALIZABLE in a spread database, unless it is READ ONLY.
    pub(crate) reads: Option<Box<Reads>>,
    /// It dropped an index, or stored rows anew, of a table that is there still, undone since or not
    /// ([`INDEX_PREFIX`](crate::INDEX_PREFIX)).
    pub(crate) drops: bool,
}

/// The queue a transaction stands in.
#[derive(Debug)]
pub(crate) struct Waiting {
    pub(crate) key: KeyId,
    pub(crate) mode: LockMode,
    /// The same number later is the same wait, unbroken, short of four billion waits between two.
    pub(crate) number: u32,
}

impl Txn {
    /// Whether it has a write in the range that did not end, of a row that `finds` finds.
    pub(crate) fn writes_in(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        mut finds: impl FnMut(Option<&[u8]>) -> bool,
    ) -> bool {
        if let Some((_, writes)) = self.state.logged() {
            let from = writes.partition_point(|w| is_before(&w.0, start));
            let mut within = writes[from..].iter().take_while(|w| !is_after(&w.0, end));
            return within.any(|w| finds(w.1.as_deref()));
        }
        self.writes.put_in_order();
        // What a savepoint can bring back counts as well.
        let marks = self.savepoints.iter().map(|(_, mark)| *mark);
        let marks: Vec<usize> = marks.chain([usize::MAX]).collect();
        self.writes.any_kept((start, end), &marks, finds)
    }

    pub(crate) fn new(opts: BeginOptions) -> Self {
        Txn {
            opts,
            state: State::Active,
            snapshot: None,
            writes: WriteSet::default(),
            depth: 0,
            savepoints: Vec::new(),
            touched: Vec::new(),
            lock_bytes: 0,
            charged: 0,
            waiting: None,
            moves: Vec::new(),
            reads: None,
            drops: false,
        }
    }
}

#[cfg(test)]
mod tests;
