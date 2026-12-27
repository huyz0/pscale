//! SERIALIZABLE in a spread database (decision OQ-79): what a transaction read is remembered, and before
//! it commits it must still be the newest, and stay so until the outcome if other groups take part.

use super::Engine;
use crate::txn::{State, Txn};
use crate::{Branch, Isolation, Reads, TxnError, TxnId};

/// What a transaction has in one group to be committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stake {
    /// Nothing: the group is no part of the commit.
    Nothing,
    /// At SERIALIZABLE in a spread database, reads that must be as they were if the transaction wrote
    /// anywhere (decision OQ-79).
    Reads,
    /// Writes or locks.
    Writes,
}

/// How many bytes the keys of one index begin with alike, and those of one table's rows: the database's
/// number, the table's in four bytes, and four of the index's or of what the rows are stored under.
///
/// The write of a key of just these bytes, which nothing else has, is the mark that they are over
/// ([`pscale_sst::over`]). In a spread database who read any of them has read that key too. And if only the
/// index is dropped, or the rows are stored anew elsewhere, later writes of the table no longer meet what
/// was read.
pub const INDEX_PREFIX: usize = 16;

/// Adds to `reads` that `key` was read of its index or of its table's rows.
pub(super) fn read_index(reads: &mut Reads, key: &[u8]) {
    if let Some((index, _)) = key.split_at_checked(INDEX_PREFIX)
        && !reads.covers(index)
    {
        reads.point(index);
    }
}

/// Adds `key` to `reads`.
pub(super) fn read_key(reads: &mut Reads, key: &[u8]) {
    reads.point(key);
    read_index(reads, key);
}

impl Txn {
    /// Whether it is SERIALIZABLE in a spread database.
    #[inline]
    pub(super) fn is_serial(&self) -> bool {
        self.opts.isolation == Isolation::Serializable && self.opts.spread.is_some()
    }
}

impl Engine {
    /// What `id` has here to be committed. Nothing if it is over or has failed.
    pub(crate) fn stake(&self, id: TxnId) -> Stake {
        let txn = self.txns.get(&id);
        match txn.filter(|t| matches!(t.state, State::Active)) {
            Some(t) if !t.touched.is_empty() => Stake::Writes,
            Some(t) if t.reads.is_some() => Stake::Reads,
            _ => Stake::Nothing,
        }
    }

    /// Whether `id` remembers what it reads: a READ ONLY one is as if at its snapshot.
    #[inline]
    pub(super) fn remembers(&self, id: TxnId) -> bool {
        let txn = self.txns.get(&id);
        txn.is_some_and(|t| t.is_serial() && !t.opts.read_only)
    }

    /// Adds to what `id` read, and charges it.
    pub(super) fn remember(
        &mut self,
        id: TxnId,
        add: impl FnOnce(&mut Reads),
    ) -> Result<(), TxnError> {
        let txn = self.txns.get_mut(&id).expect("active");
        let reads = txn.reads.get_or_insert_default();
        let had = reads.memory();
        add(reads);
        if reads.memory() == had {
            return Ok(());
        }
        self.charge(id)
    }

    /// Whether another's commit after the snapshot of `id` changed what it read.
    pub(super) fn is_behind(&self, id: TxnId) -> bool {
        let txn = self.txns.get(&id);
        let Some((reads, ts)) = txn.and_then(|t| Some((t.reads.as_deref()?, t.snapshot?))) else {
            return false;
        };
        reads.bounds().any(|(a, b)| {
            let mut over = self.data.over(a, b).iter();
            over.any(|bucket| bucket.parts.changed(a, b, ts))
        })
    }

    /// Whether `id` may not commit or, `part` of a transaction that wrote, prepare for what it read. Whoever
    /// may wait for one in its way did so before.
    pub(super) fn is_overtaken(&self, id: TxnId, part: bool) -> bool {
        let wrote = part || self.txns.get(&id).is_some_and(|t| !t.writes.is_empty());
        wrote && (self.in_the_way(id).next().is_some() || self.is_behind(id))
    }

    /// Those whose outcome is not known and matters to `id`: they write what `id` read, or are prepared at
    /// SERIALIZABLE and read what `id` writes. Below SERIALIZABLE that is for later writers to mind, but not
    /// once an index is dropped: they no longer meet what was read of it.
    pub(super) fn in_the_way(&self, id: TxnId) -> impl Iterator<Item = TxnId> {
        let txn = self.txns.get(&id).filter(|t| t.is_serial() || t.drops);
        txn.into_iter().flat_map(move |t| {
            let others = self.committing.iter().copied();
            others.filter(move |u| *u != id && self.is_in_the_way(t, *u))
        })
    }

    fn is_in_the_way(&self, txn: &Txn, other: TxnId) -> bool {
        let state = &self.txns[&other].state;
        // Those applied and not shown yet are versions already.
        let (writes, filled) = match state {
            State::Committing(r) => (&r.writes, Some(&r.filled)),
            State::Preparing(p) | State::Prepared(p, _) => (&p.writes, None),
            _ => return false,
        };
        let reads = txn.reads.as_ref();
        let filled = filled.filter(|f| !f.is_empty());
        if reads.is_some_and(|r| {
            r.covers_any(writes) || filled.is_some_and(|f| r.bounds().any(|(a, b)| f.meets(a, b)))
        }) {
            return true;
        }
        let held = state.prepare().and_then(|p| p.serial.as_ref());
        held.is_some_and(|s| txn.writes.has_any(&s.reads))
    }

    /// Whether the commit or prepare of `id` is in the log and its outcome not known.
    pub(crate) fn is_undecided(&self, id: TxnId) -> bool {
        self.txns.get(&id).is_some_and(|t| {
            matches!(
                t.state,
                State::Committing(_) | State::Preparing(_) | State::Prepared(..)
            )
        })
    }

    /// Whom `id`, asked to prepare for `decider` and prepared elsewhere maybe, waits for first: one in its
    /// way that is younger, or not SERIALIZABLE and so waits for nobody itself. None if it need not, or
    /// is to be refused, since an older one is in its way or it is behind, or it is not SERIALIZABLE.
    pub(crate) fn waits_as(&self, id: TxnId, decider: &Branch) -> Option<TxnId> {
        let own = self.txns.get(&id).filter(|t| t.is_serial())?;
        let own = (own.snapshot?, *decider);
        let is_older = |u: &TxnId| {
            let p = self.txns[u].state.prepare();
            let other = p.and_then(|p| Some((p.serial.as_ref()?.snapshot, p.decider)));
            other.is_some_and(|o| o < own)
        };
        let mut all = self.in_the_way(id).peekable();
        let first = *all.peek()?;
        (!all.any(|u| is_older(&u)) && !self.is_behind(id)).then_some(first)
    }
}
