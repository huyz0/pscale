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
    /// Waiters in arrival order; each stays until granted or gone, so a later waiter cannot pass
    /// it.
    queue: Vec<(TxnId, LockMode)>,
}

impl KeyLocks {
    fn is_empty(&self) -> bool {
        self.held.is_empty() && self.queue.is_empty()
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

    fn holder_against(&self, txn: TxnId, mode: LockMode) -> Option<TxnId> {
        let mut held = self.held.iter();
        held.find(|(t, m, _)| *t != txn && m.conflicts(mode))
            .map(|(t, _, _)| *t)
    }

    fn is_queued(&self, txn: TxnId) -> bool {
        self.queue.iter().any(|(t, _)| *t == txn)
    }

    /// The waiters that nothing blocks any more.
    fn ready(&self) -> impl Iterator<Item = TxnId> + '_ {
        let free = |(t, m): &&(TxnId, LockMode)| {
            self.holder_against(*t, *m).is_none() && self.ahead(*t, *m).next().is_none()
        };
        self.queue.iter().filter(free).map(|(t, _)| *t)
    }
}

/// One key's locks, gone through once for each mode however many wait.
pub(crate) struct Walk<'a> {
    held: &'a [(TxnId, LockMode, u32)],
    queue: &'a [(TxnId, LockMode)],
    /// Where each waiter is in the queue, by transaction.
    order: Vec<(TxnId, usize)>,
    /// For each mode, whether the holders were gone through, and how many of the queue.
    gone: [(bool, usize); 4],
}

impl Walk<'_> {
    /// How many wait: what it cost to begin.
    pub(crate) fn len(&self) -> usize {
        self.queue.len()
    }
    fn place(&self, txn: TxnId) -> Option<usize> {
        let at = self.order.binary_search_by_key(&txn, |(t, _)| *t).ok()?;
        Some(self.order[at].1)
    }

    /// Whether `txn`, which waits in `mode` and `holds` the key or not, waits for `other`.
    pub(crate) fn waits_for(
        &self,
        txn: TxnId,
        mode: LockMode,
        holds: bool,
        other: TxnId,
        other_holds: bool,
    ) -> bool {
        let mut held = self.held.iter().filter(|_| other_holds);
        held.any(|(t, m, _)| *t == other && m.conflicts(mode)) || {
            let ahead = self.place(other).filter(|at| self.place(txn) > Some(*at));
            !holds && ahead.is_some_and(|at| self.queue[at].1.conflicts(mode))
        }
    }

    /// Tells `found` whom `txn` waits for, less those that this told of before to one that waits in
    /// the same mode; `txn` itself may be among them. Returns how many it looked at.
    pub(crate) fn blockers(
        &mut self,
        txn: TxnId,
        mode: LockMode,
        holds: bool,
        mut found: impl FnMut(TxnId),
    ) -> usize {
        let place = self.place(txn).filter(|_| !holds).unwrap_or(0);
        let (holders, ahead) = &mut self.gone[mode as usize];
        let held = if *holders { &[][..] } else { self.held };
        let queue = self.queue.get(*ahead..place).unwrap_or_default();
        (*holders, *ahead) = (true, place.max(*ahead));
        let held_against = held.iter().map(|(t, m, _)| (*t, *m));
        for (t, m) in held_against.chain(queue.iter().copied()) {
            if m.conflicts(mode) {
                found(t);
            }
        }
        held.len() + queue.len()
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
        self.keys.get(key)?.holder_against(txn, mode)
    }

    /// What a request for a row waits for: a conflicting holder or, if it had to wait already,
    /// an earlier waiter it conflicts with. One that no holder blocks passes those who wait, as
    /// in Postgres, where only a waiter takes the row's heavyweight lock.
    pub(crate) fn row_blocker(&self, key: &[u8], txn: TxnId, mode: LockMode) -> Option<TxnId> {
        let locks = self.keys.get(key)?;
        locks.holder_against(txn, mode).or_else(|| {
            let queued = locks.is_queued(txn);
            locks.ahead(txn, mode).find(|_| queued)
        })
    }

    /// What a queued request waits for: a conflicting holder, or an earlier waiter it
    /// conflicts with. A transaction that already holds the key passes the queue, as in
    /// Postgres's `ProcSleep`: those waiters wait for it anyway.
    pub(crate) fn queued_blocker(&self, key: &[u8], txn: TxnId, mode: LockMode) -> Option<TxnId> {
        self.blocker(key, txn, mode)
            .or_else(|| self.keys.get(key)?.ahead(txn, mode).next())
    }

    /// Puts `txn` in the key's queue, where it keeps its place across retries.
    pub(crate) fn enqueue(&mut self, key: &[u8], txn: TxnId, mode: LockMode) {
        let locks = self.keys.entry(Box::from(key)).or_default();
        match locks.queue.iter_mut().find(|(t, _)| *t == txn) {
            Some((_, m)) => *m = mode,
            None => locks.queue.push((txn, mode)),
        }
    }

    /// Who waits for `key`, in the order they came.
    pub(crate) fn waiting(&self, key: &[u8]) -> impl Iterator<Item = TxnId> + '_ {
        let queue = self.keys.get(key).map_or(&[][..], |l| &l.queue);
        queue.iter().map(|(t, _)| *t)
    }

    /// Every other transaction `txn` waits for on `key` in `mode`: conflicting holders, and the
    /// conflicting waiters ahead of it.
    pub(crate) fn blockers<'a>(
        &'a self,
        key: &[u8],
        txn: TxnId,
        mode: LockMode,
    ) -> impl Iterator<Item = TxnId> + 'a {
        self.keys.get(key).into_iter().flat_map(move |l| {
            let queued = l.is_queued(txn);
            l.held
                .iter()
                .filter(move |(t, m, _)| *t != txn && m.conflicts(mode))
                .map(|(t, _, _)| *t)
                .chain(l.ahead(txn, mode).filter(move |_| queued))
        })
    }

    /// The locks of `key`, for a walk along who waits for whom.
    pub(crate) fn walk(&self, key: &[u8]) -> Walk<'_> {
        let locks = self.keys.get(key);
        let (held, queue) = locks.map_or((&[][..], &[][..]), |l| (&l.held, &l.queue));
        let mut order: Vec<_> = queue.iter().enumerate().map(|(i, w)| (w.0, i)).collect();
        order.sort_unstable();
        Walk {
            held,
            queue,
            order,
            gone: [(false, 0); 4],
        }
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

    /// Removes `txn` from `key`'s queue. If it gave up, whom it alone kept waiting is appended to
    /// `woken`; if it was granted, they now wait for the holder instead.
    pub(crate) fn dequeue(
        &mut self,
        key: &[u8],
        txn: TxnId,
        granted: bool,
        woken: &mut Vec<TxnId>,
    ) {
        if let Some(locks) = self.keys.get_mut(key) {
            if let Some(at) = locks.queue.iter().position(|(t, _)| *t == txn) {
                locks.queue.remove(at);
                if !granted {
                    woken.extend(locks.ready());
                }
            }
            if locks.is_empty() {
                self.keys.remove(key);
            }
        }
    }

    /// Releases what `txn` holds on `key` taken at a depth above `depth`
    /// (all of it for depth 0), and appends the waiters it blocked last to `woken`. True if
    /// anyone waits for `key`.
    pub(crate) fn release(
        &mut self,
        key: &[u8],
        txn: TxnId,
        above: Option<u32>,
        woken: &mut Vec<TxnId>,
    ) -> bool {
        let Some(locks) = self.keys.get_mut(key) else {
            return false;
        };
        let before = locks.held.len();
        locks
            .held
            .retain(|(t, _, d)| *t != txn || above.is_some_and(|a| *d <= a));
        if locks.held.len() != before {
            woken.extend(locks.ready());
        }
        let waited = !locks.queue.is_empty();
        if locks.is_empty() {
            self.keys.remove(key);
        }
        waited
    }

    /// The strongest mode `txn` holds on `key`, which covers its others.
    pub(crate) fn mode_of(&self, key: &[u8], txn: TxnId) -> Option<LockMode> {
        let held = self.keys.get(key)?.held.iter();
        held.filter(|(t, _, _)| *t == txn).map(|(_, m, _)| *m).max()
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
        t.enqueue(b"k", 2, Share);
        let mut woken = Vec::new();
        t.release(b"k", 1, Some(1), &mut woken);
        assert_eq!(woken, vec![2]);
        assert!(t.holds(b"k", 1));
        assert_eq!(t.blocker(b"k", 2, Update), Some(1));
        assert_eq!(t.blocker(b"k", 2, Share), None);
        t.release(b"k", 1, None, &mut woken);
        assert!(!t.holds(b"k", 1));
        t.dequeue(b"k", 2, false, &mut woken);
        assert_eq!(t.len(), 0);
        t.release(b"absent", 1, None, &mut woken);
        t.dequeue(b"absent", 1, false, &mut woken);
    }

    #[test]
    fn dequeue_forgets_an_empty_key() {
        let mut t = LockTable::default();
        t.enqueue(b"k", 3, Share);
        t.enqueue(b"k", 3, Update);
        assert_eq!(t.keys[&b"k"[..]].queue, vec![(3, Update)]);
        t.dequeue(b"k", 3, false, &mut Vec::new());
        assert_eq!(t.len(), 0);
        assert_eq!(t.blockers(b"none", 1, Update).count(), 0);
    }

    #[test]
    fn rows_go_to_their_waiters_in_order() {
        let mut t = LockTable::default();
        let woken = |t: &mut LockTable, of: TxnId| {
            let mut woken = Vec::new();
            t.release(b"k", of, None, &mut woken);
            woken
        };
        t.grant(b"k", 1, Update, 0);
        for (id, mode) in [
            (2, NoKeyUpdate),
            (3, NoKeyUpdate),
            (4, KeyShare),
            (5, Update),
        ] {
            assert_eq!(t.row_blocker(b"k", id, mode), Some(1));
            t.enqueue(b"k", id, mode);
        }
        // Only those who can have it now: 4 shares it with 2, whatever becomes of 3.
        assert_eq!(woken(&mut t, 1), [2, 4]);
        assert_eq!(t.row_blocker(b"k", 3, NoKeyUpdate), Some(2));
        assert_eq!(t.row_blocker(b"k", 2, NoKeyUpdate), None);
        // One that never waited passes them, and they wait on.
        assert_eq!(t.row_blocker(b"k", 6, Update), None);
        t.grant(b"k", 6, Update, 0);
        assert_eq!(t.row_blocker(b"k", 2, NoKeyUpdate), Some(6));
        assert_eq!(woken(&mut t, 6), [2, 4]);
        // The first gives up: the next is woken.
        let mut next = Vec::new();
        t.dequeue(b"k", 2, false, &mut next);
        assert_eq!(next, [3, 4]);
        // Granted: who waits behind waits for it.
        t.grant(b"k", 3, NoKeyUpdate, 0);
        next.clear();
        t.dequeue(b"k", 3, true, &mut next);
        assert!(next.is_empty());
        assert_eq!(woken(&mut t, 3), [4]);
        assert_eq!(t.blockers(b"k", 5, Update).collect::<Vec<_>>(), [4]);
    }
}
