//! Prepared transactions (decision OQ-65): this group's part of a transaction over several, from
//! its prepare in the log to its outcome. Every node holds them as the leader does, with their
//! locks, so a new leader has them before it serves.

use std::collections::BTreeMap;

use pscale_clock::Timestamp;

use super::write::LOCK_OVERHEAD;
use super::{Engine, Now, row};
use crate::txn::{State, Txn, WRITE_OVERHEAD};
use crate::{
    BeginOptions, Branch, Isolation, MAX_GROUPS, Outcome, Prepare, Reads, RecordError, Serial,
    Step, TxnError, TxnId,
};

/// Transactions whose outcome this group waits for or keeps for others.
#[derive(Debug, Default)]
pub(super) struct Doubt {
    /// Prepared, or with the prepare in the log.
    open: BTreeMap<Branch, TxnId>,
    /// Outcomes this group decided and some other part may still ask for, by log index: one
    /// entry may hold several.
    kept: BTreeMap<(u64, Branch), Outcome>,
    /// The log index of each.
    kept_at: BTreeMap<Branch, u64>,
}

impl Doubt {
    fn keep(&mut self, index: u64, o: Outcome) {
        self.kept_at.insert(o.branch, index);
        self.kept.insert((index, o.branch), o);
    }

    fn release(&mut self, branch: &Branch) {
        if let Some(index) = self.kept_at.remove(branch) {
            self.kept.remove(&(index, *branch));
        }
    }

    /// Forgets the outcomes logged below `index`.
    fn release_below(&mut self, index: u64) {
        while let Some(e) = self.kept.first_entry().filter(|e| e.key().0 < index) {
            self.kept_at.remove(&e.key().1);
            e.remove();
        }
    }
}

/// Who takes part in a transaction, as this group's prepare names them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parts {
    /// This group's part.
    pub branch: Branch,
    /// The part in the group that decides.
    pub decider: Branch,
    /// In the deciding group, every other part.
    pub others: Vec<Branch>,
}

/// What this node knows of one part of a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// No record of it.
    None,
    /// Its prepare is on its way to the log.
    Preparing,
    /// Prepared at this timestamp, and in doubt.
    Prepared(Timestamp),
    /// This group decided it: the commit timestamp, or none if it aborted.
    Decided(Option<Timestamp>),
}

impl Engine {
    /// Prepares `id` for a commit with other groups: `append` gives the record to the log, and
    /// [`Engine::on_prepared`] says that it is durable. From here on only an outcome ends it.
    /// None if the transaction had failed: it is rolled back, as it is after an error.
    pub fn prepare(
        &mut self,
        id: TxnId,
        parts: Parts,
        append: impl FnOnce(&Prepare),
    ) -> Result<Option<Timestamp>, TxnError> {
        let refused = if parts.others.len() >= MAX_GROUPS {
            Some(TxnError::TooManyGroups)
        } else if self.is_ssi(id) {
            Some(TxnError::SerializableAcrossGroups)
        } else {
            self.is_far_ahead().then_some(TxnError::ClockTooFar)
        };
        if let Some(e) = refused.filter(|_| self.active(id).is_ok()) {
            let err = self.fail(id, e);
            self.rollback(id)?;
            return Err(err);
        }
        if !self.may_commit(id, true)? {
            return Ok(None);
        }
        let ts = self.hlc.now(&Now(self.now));
        let (mut writes, filled) = self.take_writes(id);
        // A prepare keeps no sheets: a transaction of several groups fills no table by them.
        if !filled.is_empty() {
            writes.extend(filled.rows_of());
            writes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
        let txn = self.txns.get_mut(&id).expect("active");
        // It reads nothing more: its snapshot holds back no version.
        let snapshot = txn.snapshot.take();
        let serializable = txn.opts.isolation == Isolation::Serializable;
        let serial = serializable.then(|| Serial {
            snapshot: snapshot.unwrap_or(ts),
            reads: txn.reads.take().map_or_else(Reads::default, |r| *r),
        });
        let moves = std::mem::take(&mut txn.moves);
        let locks = txn.touched.iter().filter_map(|k| {
            let slot = &self.keys[*k];
            Some((Box::from(slot.key()), slot.locks.mode_of(id)?))
        });
        let mut locks: Vec<(Box<[u8]>, _)> = locks.collect();
        locks.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let record = Box::new(Prepare {
            branch: parts.branch,
            decider: parts.decider,
            others: parts.others,
            ts,
            writes,
            locks,
            moves: moves.into_iter().map(|(_, old, new)| (old, new)).collect(),
            serial,
        });
        append(&record);
        self.doubt.open.insert(record.branch, id);
        txn.state = State::Preparing(record);
        self.committing.insert(id);
        self.prune_moves();
        Ok(Some(ts))
    }

    /// The prepare of `id` is the log's entry at `index`, durably.
    pub fn on_prepared(&mut self, id: TxnId, index: u64) {
        let Some(txn) = self.txns.get_mut(&id) else {
            return;
        };
        txn.state = match std::mem::replace(&mut txn.state, State::Failed) {
            State::Preparing(p) => State::Prepared(p, index),
            other => other,
        };
    }

    /// Whether `id` has a prepare in the log or on its way.
    pub(crate) fn is_preparing(&self, id: TxnId) -> bool {
        self.txns
            .get(&id)
            .is_some_and(|t| t.state.prepare().is_some())
    }

    /// A prepare in the log's entry at `index` that this node did not append as the leader it is.
    pub fn replay_prepare(&mut self, p: Prepare, index: u64) {
        self.raise_floor(p.ts);
        let id = self.fresh_id();
        let mut txn = Txn::new(BeginOptions::new(Isolation::ReadCommitted));
        let writes = p
            .writes
            .iter()
            .map(|(k, v)| WRITE_OVERHEAD + k.len() + v.as_ref().map_or(0, |v| v.len()));
        let locks = p.locks.iter().map(|(k, _)| LOCK_OVERHEAD + k.len());
        let moves = p
            .moves
            .iter()
            .map(|(old, new)| row::move_bytes(old, new.as_deref()));
        let reads = p.serial.iter().map(|s| s.reads.memory());
        txn.charged = writes.chain(locks).chain(moves).chain(reads).sum();
        txn.state = State::Prepared(Box::new(p), index);
        self.reinstate(id, txn);
    }

    /// Puts prepared `txn` among the open ones with its locks and its pending writes.
    fn reinstate(&mut self, id: TxnId, mut txn: Txn) {
        let p = txn.state.prepare().expect("prepared");
        let mut touched = Vec::with_capacity(p.locks.len());
        for (key, mode) in &p.locks {
            let at = self.keys.enter(key);
            self.keys[at].locks.grant(id, *mode, 0);
            touched.push(at);
        }
        for (i, (key, _)) in (0..).zip(&p.writes) {
            let at = self.keys.enter(key);
            if !self.keys[at].is_touched_by(id) {
                touched.push(at);
            }
            self.keys[at].write(id, i);
        }
        self.doubt.open.insert(p.branch, id);
        self.committing.insert(id);
        self.buffered += txn.charged;
        txn.touched = touched;
        self.txns.insert(id, txn);
    }

    /// The transactions that a lost leadership does not end, for [`Engine::step_down`].
    pub(super) fn keep_prepared(&mut self) {
        self.keys.clear();
        self.committing.clear();
        self.unplaced.clear();
        self.doubt.open.clear();
        self.settle.step_down();
        self.buffered = 0;
        for (id, txn) in std::mem::take(&mut self.txns) {
            if matches!(txn.state, State::Prepared(..)) {
                self.reinstate(id, txn);
            }
        }
    }

    /// An outcome in the log's entry at `index`: the transaction commits at its timestamp or
    /// never, on every node alike. `log_from` is where this node's log begins: an outcome whose
    /// prepare is older has every write in the files already.
    pub fn resolve(&mut self, o: Outcome, index: u64) -> Result<(), RecordError> {
        if let Some(ts) = o.commit_ts {
            // Every later commit and snapshot of the group is above it.
            self.raise_floor(ts);
        }
        match self.doubt.open.get(&o.branch).copied() {
            Some(id) => self.end(id, o.commit_ts)?,
            None if o.prepared_at < self.data.log_from.unwrap_or(0) => {}
            None if self.park_outcome(o.db, o.prepared_at, o.commit_ts.is_some()) => {}
            None => return Err(RecordError::NoPrepare),
        }
        self.doubt.release_below(o.keep_from.min(index));
        if !o.others.is_empty() {
            self.doubt.keep(index, o);
        }
        Ok(())
    }

    fn end(&mut self, id: TxnId, commit_ts: Option<Timestamp>) -> Result<(), RecordError> {
        let txn = self.remove(id).expect("in doubt");
        let Some(ts) = commit_ts else {
            self.give_up(id, &txn);
            return Ok(());
        };
        let State::Prepared(p, index) = txn.state else {
            return Err(RecordError::NoPrepare);
        };
        // The writes are in the prepare: a bucket needs the log from there until it is folded.
        self.logged(index);
        let waits = self.note_commit(p.first_key(), ts);
        let moves = p.moves.into_iter().map(|(old, new)| (0, old, new));
        self.record_moves(moves.collect(), ts);
        let held = (txn.touched, txn.charged);
        self.land(id, held, p.writes, ts, waits.then_some(false))
            .map_err(RecordError::OutOfOrder)
    }

    /// Forgets the name of `txn`, which is no longer open.
    pub(super) fn forget_branch(&mut self, txn: &Txn) {
        if let Some(p) = txn.state.prepare() {
            self.doubt.open.remove(&p.branch);
        }
    }

    /// Every other part of `branch`'s transaction has logged its outcome: nobody asks for it any
    /// more.
    pub fn release_outcome(&mut self, branch: &Branch) {
        self.doubt.release(branch);
    }

    /// The outcomes this group keeps for others, with their log indexes, oldest first.
    pub fn kept_outcomes(&self) -> impl Iterator<Item = (u64, &Outcome)> {
        self.doubt.kept.iter().map(|((i, _), o)| (*i, o))
    }

    /// The one of [`Engine::kept_outcomes`] that is of `branch`.
    pub(crate) fn kept_outcome(&self, branch: &Branch) -> Option<&Outcome> {
        let index = self.doubt.kept_at.get(branch)?;
        self.doubt.kept.get(&(*index, *branch))
    }

    /// The prepares whose outcome this group does not know, with their log indexes.
    pub fn in_doubt(&self) -> impl Iterator<Item = (u64, &Prepare)> {
        let open = self.doubt.open.values().filter_map(|id| self.txns.get(id));
        open.filter_map(|t| match &t.state {
            State::Prepared(p, index) => Some((*index, &**p)),
            _ => None,
        })
    }

    /// The durable prepare of `branch` without an outcome, and its log index.
    pub(crate) fn prepared(&self, branch: &Branch) -> Option<(u64, &Prepare)> {
        let id = self.doubt.open.get(branch)?;
        match &self.txns.get(id)?.state {
            State::Prepared(p, index) => Some((*index, p)),
            _ => None,
        }
    }

    /// What this node knows of `branch`.
    pub fn standing(&self, branch: &Branch) -> Standing {
        if let Some(id) = self.doubt.open.get(branch) {
            return match &self.txns[id].state {
                State::Prepared(p, _) => Standing::Prepared(p.ts),
                _ => Standing::Preparing,
            };
        }
        let at = self.doubt.kept_at.get(branch);
        let decided = at.and_then(|i| self.doubt.kept.get(&(*i, *branch)));
        decided.map_or(Standing::None, |o| Standing::Decided(o.commit_ts))
    }

    /// Whether `id` must wait before it commits. It writes a key that a transaction in doubt writes too: no
    /// lock guards the catalog's version row, and the later outcome could come at the lower timestamp.
    /// Or it is SERIALIZABLE in a spread database, and an outcome not known yet matters to it (decision
    /// OQ-79), if it wrote here or commits with others, `part` of a transaction. Its `COMMIT` fails with
    /// [`TxnError::SerializationFailure`] while that is so.
    pub fn meets_doubt(&self, id: TxnId, part: bool) -> bool {
        self.waits_for(id, part).is_some()
    }

    fn waits_for(&self, id: TxnId, part: bool) -> Option<TxnId> {
        if !self.is_active(id) {
            // One that failed is rolled back, whoever writes what it wrote.
            return None;
        }
        let read = || {
            let wrote = part || self.txns.get(&id).is_some_and(|t| !t.writes.is_empty());
            let first = self.in_the_way(id).next().filter(|_| wrote)?;
            (!self.is_behind(id)).then_some(first)
        };
        self.doubted_by(id).or_else(read)
    }

    pub(super) fn doubted_by(&self, id: TxnId) -> Option<TxnId> {
        if self.doubt.open.is_empty() {
            return None;
        }
        let txn = self.txns.get(&id)?;
        txn.writes.keys().find_map(|k| {
            let mut others = self.keys[k].writers().iter().map(|w| w.txn);
            others.find(|w| *w != id && self.is_preparing(*w))
        })
    }

    /// Waits until nobody in doubt writes what `id` writes ([`Engine::meets_doubt`]), and at SERIALIZABLE
    /// until nobody's outcome matters to what it read. Another's may by the time `id` commits, so ask again
    /// then. `id` is prepared nowhere yet, so nobody in doubt waits for it.
    pub fn wait_out_doubt(&mut self, id: TxnId, part: bool) -> Step<()> {
        match self.waits_for(id, part) {
            Some(w) => self.wait_for_commit(id, w),
            None => Step::Done(()),
        }
    }

    /// The lowest timestamp a transaction in doubt may commit at.
    pub(super) fn doubt_from(&self) -> Option<Timestamp> {
        let open = self.doubt.open.values().filter_map(|id| self.txns.get(id));
        open.filter_map(|t| t.state.prepare()).map(|p| p.ts).min()
    }

    /// The first log index that a prepare without an outcome, or an outcome kept, is at.
    pub(super) fn doubt_holds(&self) -> Option<u64> {
        let prepares = self.in_doubt().map(|(index, _)| index).min();
        let outcomes = self.doubt.kept.keys().next().map(|(i, _)| *i);
        prepares.into_iter().chain(outcomes).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Layout, Settings};
    use pscale_fold::Installed;

    fn decided(p: &Prepare, commit_ts: Option<Timestamp>) -> Outcome {
        Outcome {
            branch: p.branch,
            db: 0,
            prepared_at: 9,
            commit_ts,
            others: vec![],
            keep_from: 0,
        }
    }

    /// AC-5: neither a compaction's horizon nor the purge of the log passes a prepare, or an
    /// outcome that is not folded.
    #[test]
    fn folds_and_purges_stay_behind_what_is_in_doubt() {
        let mut e = Engine::with_files(Settings::default(), Timestamp::ZERO, &Layout::one(1));
        let prepare = |e: &mut Engine| {
            let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
            e.write_derived(id, b"k", Some(b"v")).unwrap();
            let branch = Branch {
                group: 1,
                term: 1,
                id,
            };
            let parts = Parts {
                branch,
                decider: branch,
                others: vec![],
            };
            let mut record = None;
            e.prepare(id, parts, |p| record = Some(p.clone())).unwrap();
            e.on_prepared(id, 9);
            record.unwrap()
        };
        let oldest = |e: &mut Engine| e.fold_work(1).unwrap().oldest;
        e.data.installed_at = 20;
        assert_eq!((oldest(&mut e), e.log_needed_from()), (None, 20));
        let p = prepare(&mut e);
        assert_eq!(oldest(&mut e), Some(p.ts.prev()));
        assert_eq!(e.log_needed_from(), 9);
        e.resolve(decided(&p, None), 21).unwrap();
        assert_eq!((oldest(&mut e), e.log_needed_from()), (None, 20));
        let p = prepare(&mut e);
        let later = Timestamp::from_u64(p.ts.as_u64() + 5);
        e.resolve(decided(&p, Some(later)), 22).unwrap();
        // In memory now, and in the log from its prepare.
        assert_eq!(oldest(&mut e), Some(later.prev()));
        assert_eq!(e.log_needed_from(), 9);
        // Files with an earlier freeze would lack it.
        assert_eq!(e.needs_after(1, 22), 9);
        e.freeze(1, 23, 1, 0);
        assert_eq!(oldest(&mut e), Some(later.prev()));
        assert_eq!(e.log_needed_from(), 9);
        assert_eq!((e.needs_after(1, 22), e.needs_after(1, 23)), (9, u64::MAX));
    }

    /// Files with a freeze after a skipped prepare do not say that its writes are in them.
    #[test]
    fn a_skipped_prepare_holds_the_log_until_files_have_its_writes() {
        let mut e = Engine::with_files(Settings::default(), Timestamp::ZERO, &Layout::one(1));
        let installed = |e: &mut Engine, at, freeze_index, needs| {
            let i = Installed {
                bucket: 1,
                freeze_index,
                folds: vec![],
                floor: Timestamp::ZERO,
                settled: freeze_index,
                needs,
                purge: 0,
            };
            e.installed(&i, at);
        };
        e.park(0, 9);
        e.freeze(1, 20, 1, 0);
        installed(&mut e, 25, 20, 9);
        assert_eq!((e.log_needed_from(), e.needs_after(1, 20)), (9, 9));
        e.freeze(1, 30, 1, 0);
        installed(&mut e, 35, 30, u64::MAX);
        assert_eq!((e.log_needed_from(), e.needs_after(1, 30)), (35, u64::MAX));
    }

    /// AC-5, AC-63: one with locks or reads only holds the log until its outcome, though no fold is to come.
    #[test]
    fn locks_or_reads_alone_let_the_log_go_with_their_outcome() {
        for (commit, locks) in [(false, true), (true, true), (false, false), (true, false)] {
            let mut e = Engine::with_files(Settings::default(), Timestamp::ZERO, &Layout::one(1));
            e.data.installed_at = 20;
            let branch = Branch {
                group: 1,
                term: 1,
                id: 7,
            };
            let lock = (Box::from(&b"k"[..]), crate::LockMode::Share);
            let mut reads = Reads::default();
            reads.point(b"k");
            let snapshot = Timestamp::ZERO;
            let p = Prepare {
                branch,
                decider: branch,
                others: vec![],
                ts: Timestamp::from_u64(1 << 30),
                writes: vec![],
                locks: Vec::from_iter(locks.then_some(lock)),
                moves: vec![],
                serial: (!locks).then_some(Serial { snapshot, reads }),
            };
            e.replay_prepare(p.clone(), 9);
            assert_eq!((e.log_needed_from(), e.needs_after(1, 20)), (9, 9));
            e.resolve(decided(&p, commit.then_some(p.ts)), 21).unwrap();
            assert_eq!(e.log_needed_from(), 20);
            assert_eq!(e.needs_after(1, 20), u64::MAX);
        }
    }
}
