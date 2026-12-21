//! Row locks: Postgres's four modes, its conflict table, and per-key queues.

use std::collections::BTreeMap;

use crate::TxnId;

/// A row lock mode, weakest first (Postgres 17 docs §13.3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LockMode {
    /// `FOR KEY SHARE`: conflicts only with `FOR UPDATE`.
    KeyShare,
    /// `FOR SHARE`.
    Share,
    /// `FOR NO KEY UPDATE`, and an `UPDATE` that changes no key column.
    NoKeyUpdate,
    /// `FOR UPDATE`, a `DELETE`, and an `UPDATE` of a key column.
    Update,
}

impl LockMode {
    /// Postgres's row-level conflict table.
    pub fn conflicts(self, other: LockMode) -> bool {
        use LockMode::{KeyShare, NoKeyUpdate, Share, Update};
        match (self, other) {
            (Update, _) | (_, Update) => true,
            (NoKeyUpdate, NoKeyUpdate | Share) | (Share, NoKeyUpdate) => true,
            (KeyShare, _) | (_, KeyShare) | (Share, Share) => false,
        }
    }
}

/// What to do when a lock conflicts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitPolicy {
    /// Wait for the holder.
    Block,
    /// `NOWAIT`: fail with `55P03`.
    NoWait,
    /// `SKIP LOCKED`: skip the row.
    SkipLocked,
}

#[derive(Debug, Default)]
struct KeyLocks {
    /// (holder, mode, savepoint depth at which it was taken)
    held: Vec<(TxnId, LockMode, u32)>,
    /// Waiters in arrival order; a release empties it and each woken one queues again.
    waiting: Vec<TxnId>,
    /// Waiters of a queued (object) lock in arrival order; each stays until granted or gone,
    /// so a later request cannot pass it.
    queue: Vec<(TxnId, LockMode)>,
}

impl KeyLocks {
    fn is_empty(&self) -> bool {
        self.held.is_empty() && self.waiting.is_empty() && self.queue.is_empty()
    }
}

impl KeyLocks {
    /// The waiters `txn` may not pass: those queued before it whose mode conflicts with
    /// `mode`, none if it already holds the key.
    fn ahead(&self, txn: TxnId, mode: LockMode) -> impl Iterator<Item = TxnId> + '_ {
        let holds = self.held.iter().any(|(t, _, _)| *t == txn);
        self.queue
            .iter()
            .take_while(move |(t, _)| *t != txn && !holds)
            .filter(move |(_, m)| m.conflicts(mode))
            .map(|(t, _)| *t)
    }
}

/// The lock table of one leader.
#[derive(Debug, Default)]
pub(crate) struct LockTable {
    keys: BTreeMap<Box<[u8]>, KeyLocks>,
}

impl LockTable {
    /// The first other transaction holding a mode that conflicts with `mode`.
    pub(crate) fn blocker(&self, key: &[u8], txn: TxnId, mode: LockMode) -> Option<TxnId> {
        let locks = self.keys.get(key)?;
        locks
            .held
            .iter()
            .find(|(t, m, _)| *t != txn && m.conflicts(mode))
            .map(|(t, _, _)| *t)
    }

    /// What a queued request waits for: a conflicting holder, or an earlier waiter it
    /// conflicts with. A transaction that already holds the key passes the queue, as in
    /// Postgres's `ProcSleep`: those waiters wait for it anyway.
    pub(crate) fn queued_blocker(&self, key: &[u8], txn: TxnId, mode: LockMode) -> Option<TxnId> {
        self.blocker(key, txn, mode)
            .or_else(|| self.keys.get(key)?.ahead(txn, mode).next())
    }

    /// Puts `txn` in the queue of a queued lock, where it keeps its place across retries.
    pub(crate) fn enqueue_mode(&mut self, key: &[u8], txn: TxnId, mode: LockMode) {
        let locks = self.keys.entry(Box::from(key)).or_default();
        if !locks.queue.iter().any(|(t, _)| *t == txn) {
            locks.queue.push((txn, mode));
        }
    }

    /// Every other transaction `txn` waits for on `key` in `mode`: conflicting holders, and in
    /// a queued lock the conflicting waiters ahead of it.
    pub(crate) fn blockers<'a>(
        &'a self,
        key: &[u8],
        txn: TxnId,
        mode: LockMode,
    ) -> impl Iterator<Item = TxnId> + 'a {
        self.keys.get(key).into_iter().flat_map(move |l| {
            let queued = l.queue.iter().any(|(t, _)| *t == txn);
            l.held
                .iter()
                .filter(move |(t, m, _)| *t != txn && m.conflicts(mode))
                .map(|(t, _, _)| *t)
                .chain(l.ahead(txn, mode).filter(move |_| queued))
        })
    }

    /// Grants `mode` to `txn`; the caller checked [`LockTable::blocker`].
    /// Returns whether the key was new to `txn`.
    pub(crate) fn grant(&mut self, key: &[u8], txn: TxnId, mode: LockMode, depth: u32) -> bool {
        let locks = self.keys.entry(Box::from(key)).or_default();
        let new_key = !locks.held.iter().any(|(t, _, _)| *t == txn);
        if !locks
            .held
            .iter()
            .any(|(t, m, _)| *t == txn && *m >= mode && can_cover(*m, mode))
        {
            locks.held.push((txn, mode, depth));
        }
        new_key
    }

    /// Queues `txn` behind the holders of `key`.
    pub(crate) fn enqueue(&mut self, key: &[u8], txn: TxnId) {
        let locks = self.keys.entry(Box::from(key)).or_default();
        if !locks.waiting.contains(&txn) {
            locks.waiting.push(txn);
        }
    }

    /// Removes `txn` from `key`'s queue. If it gave up, whoever waited behind it in a queued
    /// lock is appended to `woken`; if it was granted, they now wait for the holder instead.
    pub(crate) fn dequeue(
        &mut self,
        key: &[u8],
        txn: TxnId,
        granted: bool,
        woken: &mut Vec<TxnId>,
    ) {
        if let Some(locks) = self.keys.get_mut(key) {
            locks.waiting.retain(|t| *t != txn);
            if let Some(at) = locks.queue.iter().position(|(t, _)| *t == txn) {
                locks.queue.remove(at);
                if !granted {
                    woken.extend(locks.queue[at..].iter().map(|(t, _)| *t));
                }
            }
            if locks.is_empty() {
                self.keys.remove(key);
            }
        }
    }

    /// Releases what `txn` holds on `key` taken at a depth above `depth`
    /// (all of it for depth 0), and appends the key's waiters to `woken`.
    pub(crate) fn release(
        &mut self,
        key: &[u8],
        txn: TxnId,
        above: Option<u32>,
        woken: &mut Vec<TxnId>,
    ) {
        let Some(locks) = self.keys.get_mut(key) else {
            return;
        };
        let before = locks.held.len();
        locks
            .held
            .retain(|(t, _, d)| *t != txn || above.is_some_and(|a| *d <= a));
        if locks.held.len() != before {
            woken.append(&mut locks.waiting);
            woken.extend(locks.queue.iter().map(|(t, _)| *t));
        }
        if locks.is_empty() {
            self.keys.remove(key);
        }
    }

    /// Whether `txn` still holds anything on `key`.
    pub(crate) fn holds(&self, key: &[u8], txn: TxnId) -> bool {
        self.keys
            .get(key)
            .is_some_and(|l| l.held.iter().any(|(t, _, _)| *t == txn))
    }

    /// Keys with any holder or waiter, for tests of cleanup.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }
}

/// Whether holding `held` makes a request for `want` redundant.
fn can_cover(held: LockMode, want: LockMode) -> bool {
    // Every stronger mode conflicts with at least what a weaker one does,
    // in this table, so the stronger one covers it.
    held >= want
}

#[cfg(test)]
mod tests {
    use super::LockMode::{KeyShare, NoKeyUpdate, Share, Update};
    use super::*;

    #[test]
    fn conflict_table_is_postgres() {
        // Rows: requested; columns: held. Postgres 17 docs table 13.3.
        let modes = [KeyShare, Share, NoKeyUpdate, Update];
        let want = [
            [false, false, false, true],
            [false, false, true, true],
            [false, true, true, true],
            [true, true, true, true],
        ];
        for (i, a) in modes.iter().enumerate() {
            for (j, b) in modes.iter().enumerate() {
                assert_eq!(a.conflicts(*b), want[i][j], "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn a_stronger_lock_covers_a_weaker_one() {
        let mut t = LockTable::default();
        assert!(t.grant(b"k", 1, Update, 0));
        assert!(!t.grant(b"k", 1, KeyShare, 0));
        assert_eq!(t.keys[&b"k"[..]].held.len(), 1);
        t.grant(b"j", 1, KeyShare, 0);
        t.grant(b"j", 1, Update, 0);
        assert_eq!(
            t.keys[&b"j"[..]].held.len(),
            2,
            "a weaker lock does not cover a stronger one"
        );
    }

    #[test]
    fn release_above_a_depth_keeps_older_locks() {
        let mut t = LockTable::default();
        t.grant(b"k", 1, KeyShare, 0);
        t.grant(b"k", 1, Update, 2);
        t.enqueue(b"k", 2);
        let mut woken = Vec::new();
        t.release(b"k", 1, Some(1), &mut woken);
        assert_eq!(woken, vec![2]);
        assert!(t.holds(b"k", 1));
        assert_eq!(t.blocker(b"k", 2, Update), Some(1));
        assert_eq!(t.blocker(b"k", 2, Share), None);
        t.release(b"k", 1, None, &mut woken);
        assert!(!t.holds(b"k", 1));
        assert_eq!(t.len(), 0);
        t.release(b"absent", 1, None, &mut woken);
        t.dequeue(b"absent", 1, false, &mut woken);
    }

    #[test]
    fn dequeue_forgets_an_empty_key() {
        let mut t = LockTable::default();
        t.enqueue(b"k", 3);
        t.enqueue(b"k", 3);
        assert_eq!(t.keys[&b"k"[..]].waiting, vec![3]);
        t.dequeue(b"k", 3, false, &mut Vec::new());
        assert_eq!(t.len(), 0);
        assert_eq!(t.blockers(b"none", 1, Update).count(), 0);
    }
}
