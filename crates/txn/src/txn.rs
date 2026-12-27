//! One open transaction: its snapshot, buffered writes and savepoints.

mod writes;

use std::ops::Bound;

use pscale_clock::Timestamp;

use crate::filled::Strip;
use crate::keys::KeyId;
use crate::{BeginOptions, CommitRecord, Filled, LockMode, Prepare, Reads, Write};

pub(crate) use writes::{WRITE_OVERHEAD, WriteSet};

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

/// Writes given to the log: one by one, in key order, and in whole sheets.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Writes<'a>(&'a [Write], Option<&'a Filled>);

impl Writes<'_> {
    pub(crate) fn has(self, key: &[u8]) -> bool {
        self.0.binary_search_by(|(k, _)| (**k).cmp(key)).is_ok()
            || self.1.is_some_and(|f| f.find(key).is_some())
    }

    pub(crate) fn meets(self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        let at = self.0.partition_point(|(k, _)| is_before(k, start));
        self.0.get(at).is_some_and(|(k, _)| !is_after(k, end))
            || self.1.is_some_and(|f| f.meets(start, end))
    }
}

impl State {
    /// Whether the session may still end it.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, State::Active | State::Failed)
    }

    /// The writes given to the log, in key order, and the timestamp they will have at the
    /// least.
    pub(crate) fn logged(&self) -> Option<(Timestamp, Writes<'_>)> {
        match self {
            State::Active | State::Failed => None,
            State::Committing(r) => Some((r.commit_ts, Writes(&r.writes, Some(&r.filled)))),
            State::Preparing(p) | State::Prepared(p, _) => Some((p.ts, Writes(&p.writes, None))),
            State::Settling(s) => Some((s.ts, Writes(&s.writes, None))),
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
    /// It lets others pass.
    pub(crate) aside: bool,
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
        if let Some((_, Writes(writes, filled))) = self.state.logged() {
            let from = writes.partition_point(|w| is_before(&w.0, start));
            let mut within = writes[from..].iter().take_while(|w| !is_after(&w.0, end));
            let strips = filled.map(|f| f.strips((start, end), usize::MAX));
            let mut rows = strips.into_iter().flatten().flat_map(Strip::rows);
            return within.any(|w| finds(w.1.as_deref())) || rows.any(|r| finds(r.1));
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
