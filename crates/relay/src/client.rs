//! What the client's node keeps of a session, wherever that runs.

use std::io;
use std::sync::Arc;

use pscale_wire::budget::MemoryBudget;
use pscale_wire::startup::Startup;
use pscale_wire::{Block, IDLE_BUFFER, Malformed, Pending, Portable, Resume, TxStatus};

/// What the client's node keeps of a session, which outlives any node that runs it.
pub(crate) struct Client<W> {
    pub(crate) pid: u32,
    pub(crate) key: u32,
    pub(crate) startup: Startup,
    pub(crate) to: W,
    /// What the client sent and no session has taken.
    pub(crate) input: Vec<u8>,
    /// The room for it.
    pub(crate) held: Option<Held>,
    /// Bytes to come of a message that is answered already.
    pub(crate) discard: usize,
    /// The client has been told that its session began.
    pub(crate) began: bool,
    pub(crate) kept: Kept,
    /// The status last told.
    pub(crate) status: TxStatus,
    pub(crate) block: Block,
    pub(crate) skip: bool,
}

/// Bytes held from the node's budget for large messages.
pub(crate) struct Held(Arc<MemoryBudget>, usize);

impl Held {
    /// Room for `n` bytes, or none if the budget has no more. A small message needs none.
    pub(crate) fn take(budget: &Arc<MemoryBudget>, n: usize) -> Option<Held> {
        let n = n.saturating_sub(IDLE_BUFFER);
        budget.take(n).then(|| Held(Arc::clone(budget), n))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.give(self.1);
    }
}

/// What a session takes along, up to the last `ReadyForQuery` the client was sent.
#[derive(Default)]
pub(crate) struct Kept {
    portable: Portable,
    /// Changes since.
    pending: Pending,
}

fn malformed(_: Malformed) -> io::Error {
    io::Error::other("a session's state is malformed")
}

impl Kept {
    /// Notes `changes`; `done` once a `ReadyForQuery` comes with them.
    pub(crate) fn note(&mut self, changes: &[u8], done: bool) -> io::Result<()> {
        if !done {
            let r = self.pending.add(changes, &self.portable);
            return r.map_err(malformed);
        }
        self.settle();
        self.portable.apply(changes).map_err(malformed)
    }

    /// The session handled all that it noted.
    pub(crate) fn settle(&mut self) {
        self.portable.settle(&mut self.pending);
    }

    /// What was noted since the last `ReadyForQuery` is lost.
    pub(crate) fn forget(&mut self) {
        self.pending = Pending::default();
    }
}

impl<W> Client<W> {
    /// How the session goes on, or none if it has not begun.
    pub(crate) fn resume(&self) -> Option<Resume> {
        self.began.then(|| Resume {
            portable: self.kept.portable.clone(),
            block: self.block,
            skip: self.skip,
        })
    }

    /// The session stopped at one node to go on at another, with nothing under way.
    pub(crate) fn stopped(&mut self) {
        self.kept.settle();
        self.block = match self.status {
            // No other goes along.
            TxStatus::InBlock => Block::Begun,
            _ => Block::None,
        };
    }

    /// The session went on, or began.
    pub(crate) fn settled(&mut self) {
        (self.began, self.block, self.skip) = (true, Block::None, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_is_given_back() {
        let budget = Arc::new(MemoryBudget::new(100));
        let held = Held::take(&budget, IDLE_BUFFER + 60);
        assert!(held.is_some() && Held::take(&budget, IDLE_BUFFER + 60).is_none());
        assert!(Held::take(&budget, IDLE_BUFFER).is_some());
        drop(held);
        assert!(Held::take(&budget, IDLE_BUFFER + 60).is_some());
    }

    /// Settings as a session writes them.
    fn set(value: u8) -> Vec<u8> {
        vec![b'S', 0, 0, 0, 1, value]
    }

    #[test]
    fn what_was_noted_counts_once_a_session_settled_it() {
        let written = |k: &Kept| {
            let mut all = Vec::new();
            k.portable.encode(&mut all);
            all
        };
        let mut k = Kept::default();
        k.note(&set(1), true).unwrap();
        assert_eq!(written(&k), set(1));
        k.note(&set(2), false).unwrap();
        assert_eq!(written(&k), set(1));
        // Its node was lost.
        k.forget();
        k.settle();
        assert_eq!(written(&k), set(1));
        // It stopped by itself, or went on to its `ReadyForQuery`.
        k.note(&set(3), false).unwrap();
        k.settle();
        assert_eq!(written(&k), set(3));
        k.note(&set(4), false).unwrap();
        k.note(&[], true).unwrap();
        assert_eq!(written(&k), set(4));
    }
}
