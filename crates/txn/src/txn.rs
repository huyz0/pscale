//! One open transaction: its snapshot, buffered writes and savepoints.

use std::collections::{BTreeMap, BTreeSet};

use pscale_clock::Timestamp;

use crate::{BeginOptions, CommitRecord, LockMode, Prepare, Write};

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

/// One buffered write, and the key's write before it.
#[derive(Debug)]
struct Logged {
    write: Write,
    prev: Option<usize>,
}

/// Writes in order, so a savepoint is a length to truncate to and a statement's view of its own
/// transaction is a length to read below.
#[derive(Debug, Default)]
pub(crate) struct WriteSet {
    log: Vec<Logged>,
    latest: BTreeMap<Box<[u8]>, usize>,
    bytes: usize,
}

impl WriteSet {
    pub(crate) fn put(&mut self, key: &[u8], value: Option<&[u8]>) {
        self.bytes += WRITE_OVERHEAD + key.len() + value.map_or(0, <[u8]>::len);
        let prev = self.latest.insert(Box::from(key), self.log.len());
        self.log.push(Logged {
            write: (Box::from(key), value.map(Box::from)),
            prev,
        });
    }

    /// The buffered write of `key`: `Some(None)` is a delete.
    pub(crate) fn get(&self, key: &[u8]) -> Option<Option<&[u8]>> {
        self.get_at(key, usize::MAX)
    }

    /// The buffered write of `key` among the first `mark` writes.
    pub(crate) fn get_at(&self, key: &[u8], mark: usize) -> Option<Option<&[u8]>> {
        let i = self.below(*self.latest.get(key)?, mark)?;
        Some(self.log[i].write.1.as_deref())
    }

    /// Whether `key` was written after the first `mark` writes.
    pub(crate) fn written_after(&self, key: &[u8], mark: usize) -> bool {
        self.latest.get(key).is_some_and(|&i| i >= mark)
    }

    /// The write of the key of write `i` that is newest among the first `mark`.
    fn below(&self, mut i: usize, mark: usize) -> Option<usize> {
        while i >= mark {
            i = self.log[i].prev?;
        }
        Some(i)
    }

    /// The lowest key written.
    pub(crate) fn first_key(&self) -> Option<&[u8]> {
        self.latest.first_key_value().map(|(k, _)| &**k)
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

    /// Keys written, in key order, with their latest value among the first `mark` writes.
    pub(crate) fn range<'a>(
        &'a self,
        start: std::ops::Bound<&[u8]>,
        end: std::ops::Bound<&[u8]>,
        mark: usize,
    ) -> impl Iterator<Item = (&'a [u8], Option<&'a [u8]>)> + 'a {
        let empty = crate::engine::is_empty_range(start, end);
        let none: &[u8] = &[];
        let bounds = if empty {
            (
                std::ops::Bound::Included(none),
                std::ops::Bound::Excluded(none),
            )
        } else {
            (start, end)
        };
        self.latest
            .range::<[u8], _>(bounds)
            .filter_map(move |(k, &i)| {
                let i = self.below(i, mark)?;
                Some((&**k, self.log[i].write.1.as_deref()))
            })
    }

    /// Drops writes after the first `len`; returns the keys no longer written.
    pub(crate) fn truncate(&mut self, len: usize) -> Vec<Box<[u8]>> {
        let dropped: BTreeSet<Box<[u8]>> = self.log.drain(len..).map(|l| l.write.0).collect();
        self.latest.clear();
        self.bytes = 0;
        for (i, l) in self.log.iter().enumerate() {
            let (k, v) = &l.write;
            self.bytes += WRITE_OVERHEAD + k.len() + v.as_ref().map_or(0, |b| b.len());
            self.latest.insert(k.clone(), i);
        }
        dropped
            .into_iter()
            .filter(|k| !self.latest.contains_key(k))
            .collect()
    }

    /// The final write per key, in key order.
    pub(crate) fn into_writes(self) -> Vec<Write> {
        let WriteSet {
            mut log, latest, ..
        } = self;
        latest
            .into_values()
            .map(|i| std::mem::take(&mut log[i].write))
            .collect()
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
    pub(crate) locked: BTreeSet<Box<[u8]>>,
    /// Bytes charged for row locks, against `max_write_bytes` with the writes.
    pub(crate) lock_bytes: usize,
    /// Its bytes counted in the engine's total.
    pub(crate) charged: usize,
    pub(crate) waiting: Option<Waiting>,
    /// Rows this transaction gave another key, or took theirs from.
    pub(crate) moves: Vec<Move>,
}

/// The queue a transaction stands in.
#[derive(Debug)]
pub(crate) struct Waiting {
    pub(crate) key: Box<[u8]>,
    pub(crate) mode: LockMode,
    /// The same number later is the same wait, unbroken: no other of this transaction has it, short
    /// of four billion waits of others between two of its own.
    pub(crate) number: u32,
}

impl Txn {
    pub(crate) fn new(opts: BeginOptions) -> Self {
        Txn {
            opts,
            state: State::Active,
            snapshot: None,
            writes: WriteSet::default(),
            depth: 0,
            savepoints: Vec::new(),
            locked: BTreeSet::new(),
            lock_bytes: 0,
            charged: 0,
            waiting: None,
            moves: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound::Unbounded;

    use super::*;

    #[test]
    fn truncate_restores_earlier_writes_and_reports_dropped_keys() {
        let mut w = WriteSet::default();
        w.put(b"a", Some(b"1"));
        let mark = w.len();
        w.put(b"a", Some(b"2"));
        w.put(b"b", None);
        assert_eq!(w.get(b"a"), Some(Some(&b"2"[..])));
        assert_eq!(w.get(b"b"), Some(None));
        let dropped = w.truncate(mark);
        assert_eq!(dropped, vec![Box::from(&b"b"[..])]);
        assert_eq!(w.get(b"a"), Some(Some(&b"1"[..])));
        assert_eq!(w.get(b"b"), None);
        assert_eq!(w.bytes(), WRITE_OVERHEAD + 2);
        assert_eq!(w.range(Unbounded, Unbounded, usize::MAX).count(), 1);
    }

    #[test]
    fn a_mark_hides_later_writes() {
        let mut w = WriteSet::default();
        w.put(b"a", Some(b"1"));
        w.put(b"a", Some(b"2"));
        w.put(b"b", Some(b"3"));
        w.put(b"a", None);
        let at = |m: usize| {
            (
                w.get_at(b"a", m).map(|v| v.map(<[u8]>::to_vec)),
                w.range(Unbounded, Unbounded, m).count(),
            )
        };
        assert_eq!(at(0), (None, 0));
        assert_eq!(at(1), (Some(Some(b"1".to_vec())), 1));
        assert_eq!(at(2), (Some(Some(b"2".to_vec())), 1));
        assert_eq!(at(3), (Some(Some(b"2".to_vec())), 2));
        assert_eq!(at(4), (Some(None), 2));
    }

    #[test]
    fn into_writes_keeps_the_last_write_per_key_in_key_order() {
        let mut w = WriteSet::default();
        w.put(b"b", Some(b"1"));
        w.put(b"a", Some(b"1"));
        w.put(b"b", None);
        assert!(!w.is_empty());
        let out = w.into_writes();
        assert_eq!(
            out,
            vec![
                (Box::from(&b"a"[..]), Some(Box::from(&b"1"[..]))),
                (Box::from(&b"b"[..]), None)
            ]
        );
    }
}
