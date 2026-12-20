//! One open transaction: its snapshot, buffered writes and savepoints.

use std::collections::{BTreeMap, BTreeSet};

use pscale_clock::Timestamp;

use crate::{BeginOptions, CommitRecord, LockMode, Write};

/// Bytes charged per buffered write on top of key and value.
const WRITE_OVERHEAD: usize = 32;

#[derive(Debug)]
pub(crate) enum State {
    Active,
    /// Failed: only a rollback is accepted.
    Failed,
    /// The record is in the log, not yet durable.
    Committing(CommitRecord),
}

/// Writes in order, so a savepoint is a length to truncate to.
#[derive(Debug, Default)]
pub(crate) struct WriteSet {
    log: Vec<Write>,
    latest: BTreeMap<Box<[u8]>, usize>,
    bytes: usize,
}

impl WriteSet {
    pub(crate) fn put(&mut self, key: &[u8], value: Option<&[u8]>) {
        self.bytes += WRITE_OVERHEAD + key.len() + value.map_or(0, <[u8]>::len);
        self.latest.insert(Box::from(key), self.log.len());
        self.log.push((Box::from(key), value.map(Box::from)));
    }

    /// The buffered write of `key`: `Some(None)` is a delete.
    pub(crate) fn get(&self, key: &[u8]) -> Option<Option<&[u8]>> {
        self.latest.get(key).map(|&i| self.log[i].1.as_deref())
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

    /// Keys written, in key order, with their latest value.
    pub(crate) fn range<'a>(
        &'a self,
        start: std::ops::Bound<&[u8]>,
        end: std::ops::Bound<&[u8]>,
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
            .map(|(k, &i)| (&**k, self.log[i].1.as_deref()))
    }

    /// Drops writes after the first `len`; returns the keys no longer written.
    pub(crate) fn truncate(&mut self, len: usize) -> Vec<Box<[u8]>> {
        let dropped: BTreeSet<Box<[u8]>> = self.log.drain(len..).map(|(k, _)| k).collect();
        self.latest.clear();
        self.bytes = 0;
        for (i, (k, v)) in self.log.iter().enumerate() {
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
            .map(|i| std::mem::take(&mut log[i]))
            .collect()
    }
}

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
    pub(crate) waiting: Option<(Box<[u8]>, LockMode)>,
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
            waiting: None,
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
        assert_eq!(w.range(Unbounded, Unbounded).count(), 1);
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
