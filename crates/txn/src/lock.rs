//! Row locks: Postgres's four modes, its conflict table, and one key's holders and queue.

use smallvec::SmallVec;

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

/// The holders and the waiters of one key.
#[derive(Debug, Default)]
pub(crate) struct KeyLocks {
    /// (holder, mode, savepoint depth at which it was taken); one nearly always.
    held: SmallVec<[(TxnId, LockMode, u32); 1]>,
    /// Waiters in arrival order; each stays until granted or gone, so a later waiter cannot pass
    /// it.
    queue: Vec<(TxnId, LockMode)>,
}

impl KeyLocks {
    pub(crate) fn is_empty(&self) -> bool {
        self.held.is_empty() && self.queue.is_empty()
    }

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

    /// What a request for a row waits for: a conflicting holder or, if it had to wait already,
    /// an earlier waiter it conflicts with. One that no holder blocks passes those who wait, as
    /// in Postgres, where only a waiter takes the row's heavyweight lock.
    pub(crate) fn row_blocker(&self, txn: TxnId, mode: LockMode) -> Option<TxnId> {
        self.holder_against(txn, mode).or_else(|| {
            let queued = self.is_queued(txn);
            self.ahead(txn, mode).find(|_| queued)
        })
    }

    /// What a queued request waits for: a conflicting holder, or an earlier waiter it
    /// conflicts with. A transaction that already holds the key passes the queue, as in
    /// Postgres's `ProcSleep`: those waiters wait for it anyway.
    pub(crate) fn queued_blocker(&self, txn: TxnId, mode: LockMode) -> Option<TxnId> {
        self.holder_against(txn, mode)
            .or_else(|| self.ahead(txn, mode).next())
    }

    #[cfg(test)]
    pub(crate) fn queue_capacity(&self) -> usize {
        self.queue.capacity()
    }

    /// Puts `txn` in the queue, where it keeps its place across retries.
    pub(crate) fn enqueue(&mut self, txn: TxnId, mode: LockMode) {
        match self.queue.iter_mut().find(|(t, _)| *t == txn) {
            Some((_, m)) => *m = mode,
            None => self.queue.push((txn, mode)),
        }
    }

    /// Who waits, in the order they came.
    pub(crate) fn waiting(&self) -> impl Iterator<Item = TxnId> + '_ {
        self.queue.iter().map(|(t, _)| *t)
    }

    /// Every other transaction `txn` waits for in `mode`: conflicting holders, and the
    /// conflicting waiters ahead of it.
    pub(crate) fn blockers(&self, txn: TxnId, mode: LockMode) -> impl Iterator<Item = TxnId> + '_ {
        let queued = self.is_queued(txn);
        self.held
            .iter()
            .filter(move |(t, m, _)| *t != txn && m.conflicts(mode))
            .map(|(t, _, _)| *t)
            .chain(self.ahead(txn, mode).filter(move |_| queued))
    }

    /// For a walk along who waits for whom.
    pub(crate) fn walk(&self) -> Walk<'_> {
        let waiters = self.queue.iter().enumerate();
        let mut order: Vec<_> = waiters.map(|(i, w)| (w.0, i)).collect();
        order.sort_unstable();
        Walk {
            held: &self.held,
            queue: &self.queue,
            order,
            gone: [(false, 0); 4],
        }
    }

    /// Grants `mode` to `txn`; the caller checked who blocks it. Returns whether it held nothing
    /// here before.
    pub(crate) fn grant(&mut self, txn: TxnId, mode: LockMode, depth: u32) -> bool {
        let held = self.mode_of(txn);
        if held.is_none_or(|m| !can_cover(m, mode)) {
            self.held.push((txn, mode, depth));
        }
        held.is_none()
    }

    /// Removes `txn` from the queue. If it gave up, whom it alone kept waiting is appended to
    /// `woken`; if it was granted, they now wait for the holder instead.
    pub(crate) fn dequeue(&mut self, txn: TxnId, granted: bool, woken: &mut Vec<TxnId>) {
        if let Some(at) = self.queue.iter().position(|(t, _)| *t == txn) {
            self.queue.remove(at);
            if !granted {
                woken.extend(self.ready());
            }
        }
    }

    /// Releases what `txn` took at a depth above `above` (all of it for `None`), and appends the
    /// waiters it blocked last to `woken`. Whether it released a key that others wait for.
    pub(crate) fn release(
        &mut self,
        txn: TxnId,
        above: Option<u32>,
        woken: &mut Vec<TxnId>,
    ) -> bool {
        let before = self.held.len();
        self.held
            .retain(|(t, _, d)| *t != txn || above.is_some_and(|a| *d <= a));
        let waited_for = self.held.len() != before && !self.queue.is_empty();
        if waited_for {
            woken.extend(self.ready());
        }
        waited_for
    }

    /// The strongest mode `txn` holds, which covers its others.
    pub(crate) fn mode_of(&self, txn: TxnId) -> Option<LockMode> {
        let held = self.held.iter();
        held.filter(|(t, _, _)| *t == txn).map(|(_, m, _)| *m).max()
    }

    /// Whether `txn` still holds anything.
    pub(crate) fn holds(&self, txn: TxnId) -> bool {
        self.held.iter().any(|(t, _, _)| *t == txn)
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
        let mut k = KeyLocks::default();
        assert!(k.grant(1, Update, 0));
        assert!(!k.grant(1, KeyShare, 0));
        assert_eq!(k.held.len(), 1);
        let mut j = KeyLocks::default();
        assert!(j.grant(1, KeyShare, 0));
        assert!(!j.grant(1, Update, 0));
        assert_eq!(
            j.held.len(),
            2,
            "a weaker lock does not cover a stronger one"
        );
        assert_eq!((j.mode_of(1), j.mode_of(2)), (Some(Update), None));
    }

    #[test]
    fn release_above_a_depth_keeps_older_locks() {
        let mut k = KeyLocks::default();
        k.grant(1, KeyShare, 0);
        k.grant(1, Update, 2);
        k.enqueue(2, Share);
        let mut woken = Vec::new();
        k.release(1, Some(1), &mut woken);
        assert_eq!(woken, vec![2]);
        assert!(k.holds(1));
        assert_eq!(k.holder_against(2, Update), Some(1));
        assert_eq!(k.holder_against(2, Share), None);
        k.release(1, None, &mut woken);
        assert!(!k.holds(1) && !k.is_empty());
        k.dequeue(2, false, &mut woken);
        assert!(k.is_empty());
        k.release(1, None, &mut woken);
        k.dequeue(1, false, &mut woken);
        assert_eq!(woken, vec![2, 2]);
    }

    #[test]
    fn a_waiter_that_asks_again_keeps_its_place() {
        let mut k = KeyLocks::default();
        k.enqueue(3, Share);
        k.enqueue(4, Share);
        k.enqueue(3, Update);
        assert_eq!(k.queue, vec![(3, Update), (4, Share)]);
        k.dequeue(3, false, &mut Vec::new());
        k.dequeue(4, false, &mut Vec::new());
        assert!(k.is_empty());
        assert_eq!(k.blockers(1, Update).count(), 0);
    }

    #[test]
    fn rows_go_to_their_waiters_in_order() {
        let mut k = KeyLocks::default();
        let woken = |k: &mut KeyLocks, of: TxnId| {
            let mut woken = Vec::new();
            k.release(of, None, &mut woken);
            woken
        };
        k.grant(1, Update, 0);
        for (id, mode) in [
            (2, NoKeyUpdate),
            (3, NoKeyUpdate),
            (4, KeyShare),
            (5, Update),
        ] {
            assert_eq!(k.row_blocker(id, mode), Some(1));
            k.enqueue(id, mode);
        }
        // Only those who can have it now: 4 shares it with 2, whatever becomes of 3.
        assert_eq!(woken(&mut k, 1), [2, 4]);
        assert_eq!(k.row_blocker(3, NoKeyUpdate), Some(2));
        assert_eq!(k.row_blocker(2, NoKeyUpdate), None);
        // One that never waited passes them, and they wait on.
        assert_eq!(k.row_blocker(6, Update), None);
        k.grant(6, Update, 0);
        assert_eq!(k.row_blocker(2, NoKeyUpdate), Some(6));
        assert_eq!(woken(&mut k, 6), [2, 4]);
        // The first gives up: the next is woken.
        let mut next = Vec::new();
        k.dequeue(2, false, &mut next);
        assert_eq!(next, [3, 4]);
        // Granted: who waits behind waits for it.
        k.grant(3, NoKeyUpdate, 0);
        next.clear();
        k.dequeue(3, true, &mut next);
        assert!(next.is_empty());
        assert_eq!(woken(&mut k, 3), [4]);
        assert_eq!(k.blockers(5, Update).collect::<Vec<_>>(), [4]);
    }
}
