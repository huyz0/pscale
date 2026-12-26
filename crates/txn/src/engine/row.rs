//! Row operations of `INSERT`, `UPDATE` and `DELETE`: the unique insert, and finding what
//! became of a row since the statement's view.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use pscale_clock::Timestamp;

use super::serial::read_key;
use super::{Engine, Known, Memory, View};
use crate::txn::Move;
use crate::{Isolation, LockMode, Step, TxnError, TxnId};

/// Bytes charged per moved row on top of its two keys.
const MOVE_OVERHEAD: usize = 96;

/// What a moved row is charged: the old key is held twice.
pub(super) fn move_bytes(old: &[u8], new: Option<&[u8]>) -> usize {
    MOVE_OVERHEAD + 2 * old.len() + new.map_or(0, <[u8]>::len)
}

/// A unique insert's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insert {
    /// Written.
    Inserted,
    /// The key is live: `23505`, for the caller to report.
    Exists,
}

/// Where a row the statement saw is now ([`Engine::lock_current`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Current {
    /// Locked, and as the view saw it.
    Same,
    /// READ COMMITTED: changed since, locked under this key; re-check its newest version
    /// ([`Engine::read_latest`]).
    Changed(Box<[u8]>),
    /// READ COMMITTED: deleted since; skip it.
    Deleted,
    /// This transaction wrote it after the view: Postgres's `TM_SelfModified`, skipped too.
    SelfModified,
    /// Another transaction has it, and was not waited for ([`Engine::lock_rows`]).
    Held,
}

impl Current {
    /// Whether the row is there and locked.
    pub fn is_locked(&self) -> bool {
        matches!(self, Current::Same | Current::Changed(_))
    }
}

type MovedAt = (Box<[u8]>, Timestamp);

/// Rows whose keys commits changed: to another primary key, the same one, or none where another
/// row took it, until no open transaction has an older snapshot.
#[derive(Debug, Default)]
pub(super) struct Moves {
    /// By old key and commit; an empty key is another partition.
    to: BTreeMap<MovedAt, Option<Box<[u8]>>>,
    order: VecDeque<(Timestamp, Box<[u8]>)>,
    bytes: usize,
    /// Of commits up to here, moves may be missing.
    forgotten: Timestamp,
}

impl Moves {
    /// The first commit from `ts` on that moved the row under `key`.
    fn first_from(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        if self.to.is_empty() {
            return None;
        }
        let mut from = self.to.range((Box::from(key), ts)..);
        let ((k, at), _) = from.next()?;
        (**k == *key).then_some(*at)
    }

    /// Whether the row under `key` left it in the commit at `ts`.
    pub(super) fn left(&self, key: &[u8], ts: Timestamp) -> bool {
        let to = match self.to.is_empty() {
            true => None,
            false => self.to.get(&(Box::from(key), ts)),
        };
        to.is_some_and(|to| to.as_deref() != Some(key))
    }

    fn insert(&mut self, old: Box<[u8]>, ts: Timestamp, new: Option<Box<[u8]>>) {
        self.bytes += move_bytes(&old, new.as_deref());
        self.order.push_back((ts, old.clone()));
        self.to.insert((old, ts), new);
    }

    /// Moves of commits up to `ts` may be missing.
    pub(super) fn forget(&mut self, ts: Timestamp) {
        self.forgotten = self.forgotten.max(ts);
    }

    /// The oldest snapshot whose later moves are all here.
    pub(super) fn known_from(&self) -> Timestamp {
        self.forgotten
    }

    /// Forgets all.
    pub(super) fn clear(&mut self) {
        self.prune(Timestamp::MAX);
    }

    /// Forgets the moves at or below `ts`: every open snapshot saw them.
    fn prune(&mut self, ts: Timestamp) {
        while let Some((at, old)) = self.order.pop_front_if(|(at, _)| *at <= ts) {
            self.forget(at);
            // One move per key and commit: `record_moves` sees to it.
            let first = self
                .to
                .range((old.clone(), Timestamp::ZERO)..=(old.clone(), ts))
                .next()
                .map(|(k, _)| k.clone());
            if let Some(new) = first.and_then(|k| self.to.remove(&k)) {
                self.bytes -= move_bytes(&old, new.as_deref());
            }
        }
    }
}

impl Engine {
    /// `INSERT` of a row or a unique index entry: waits for an uncommitted write of `key`, not
    /// for a transaction that only locked it, then answers from the newest version at every
    /// isolation level, as Postgres's unique check does. At SERIALIZABLE a dangerous structure
    /// fails with `40001` before the duplicate is reported; in a spread database so does any
    /// change of the key after the snapshot.
    ///
    /// [`Memory::Below`]: nothing was done, and the newest version is in the files, if there is
    /// one. The caller reads them and calls again with what they said, `known`, which counts
    /// only while the files are the same.
    pub fn insert_unique(
        &mut self,
        id: TxnId,
        key: &[u8],
        value: &[u8],
        known: Option<&Known>,
    ) -> Result<Step<Memory<Insert>>, TxnError> {
        self.writable(id)?;
        let remembers = match self.remembers(id) {
            true => Some(self.snapshot(id)?),
            false => None,
        };
        let look = self.keys.look(key);
        let slot = look.id.map(|at| &self.keys[at]);
        let contended = slot.is_some_and(|s| s.writers().iter().any(|w| w.txn != id));
        let own = self.own_newest(id, slot, key);
        let own = own.and_then(|at| self.txns[&id].writes.get_at(at, usize::MAX));
        let own = own.map(|v| v.is_some());
        let live = match own {
            Some(own) => own,
            // It waits below, and then looks again.
            None if contended => false,
            None => match self.data.latest(key) {
                Memory::Has(v) => v.is_some_and(|v| v.value.is_some()),
                Memory::Below(base) => match (known, &base.files) {
                    (Some(k), Some(f)) if Arc::ptr_eq(&k.files, f) => k.value.is_some(),
                    _ => return Ok(Step::Done(Memory::Below(base))),
                },
            },
        };
        let looks = remembers.filter(|_| !contended && own.is_none());
        // Taken or free, that is to be so since its snapshot. Memory has every later version.
        if looks.is_some_and(|ts| self.data.first_after(key, ts).is_some()) {
            return Err(self.fail(id, TxnError::SerializationFailure));
        }
        if live && !contended {
            if self.is_ssi(id) {
                self.snapshot(id)?;
                self.conflict_in(id, key, |_| true)?;
            }
            if looks.is_some() {
                self.remember(id, |r| read_key(r, key))?;
            }
            self.cancel_wait(id);
            return Ok(Step::Done(Memory::Has(Insert::Exists)));
        }
        let blocker = slot.and_then(|s| s.locks.row_blocker(id, LockMode::Update));
        if let (Some(blocker), Some(at)) = (blocker, look.id) {
            if contended {
                self.keys[at].await_writer(id);
            }
            return Ok(self.wait_for(id, at, LockMode::Update, blocker));
        }
        debug_assert!(!contended, "a unique key is written only under its lock");
        self.snapshot(id)?;
        let at = self.keys.enter_at(key, look);
        self.stop_waiting(id, at, LockMode::Update);
        self.hold(id, at, LockMode::Update)?;
        self.check_size(id, key, Some(value))?;
        self.put(id, at, key, Some(value))?;
        if own.is_some() {
            // It deleted a row there: whoever waits for that one must not take this for it.
            self.moved(id, key, None)?;
        }
        Ok(Step::Done(Memory::Has(Insert::Inserted)))
    }

    /// Locks the row `view` saw under `key` where it is now. It walks the row's changes since
    /// the view one commit at a time: an update leaves it under its key, a changed primary key
    /// moves it ([`Engine::note_move`]), and a delete ends it even if the key is live again,
    /// as Postgres follows `t_ctid`. FOR KEY SHARE passes over updates that keep the key: the
    /// row is the one the view saw. At REPEATABLE READ and SERIALIZABLE any other change fails
    /// with `40001`, and in a READ ONLY transaction the lock itself with `25006`.
    pub fn lock_current(
        &mut self,
        id: TxnId,
        view: View,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Step<Current>, TxnError> {
        self.lock_found(id, view, (key, mode), true)
    }

    /// [`Engine::lock_current`]; unless it `queues`, [`Current::Held`] where that waits for one that
    /// may go on. It waits all the same for one that only its outcome ends: the client may have been
    /// told already that it committed.
    pub(super) fn lock_found(
        &mut self,
        id: TxnId,
        view: View,
        (key, mode): (&[u8], LockMode),
        queues: bool,
    ) -> Result<Step<Current>, TxnError> {
        self.writable(id)?;
        let mut at = Cow::Borrowed(key);
        let mut seen = view.ts;
        let mut changed = false;
        let locked = loop {
            let look = self.keys.look(&at);
            let slot = look.id.map(|at| &self.keys[at]);
            if let Some(w) = slot.and_then(|s| self.settling_writer(s.writers())) {
                return Ok(self.wait_for_commit(id, w));
            }
            let txn = &self.txns[&id];
            let newest = self.own_newest(id, slot, &at);
            // The versions it did not see come first: whoever holds the key now, this statement
            // too, may have put another row under it once the one it looks for was gone. Only an
            // own write that the view sees kept every other from the key.
            let own = newest.and_then(|w| txn.writes.get_at(w, view.mark));
            let next = if own.is_some() {
                None
            } else {
                self.changed_after(&at, seen, mode)
            };
            let Some(next) = next else {
                if newest.is_some_and(|w| w as usize >= view.mark) {
                    self.cancel_wait(id);
                    return Ok(Step::Done(Current::SelfModified));
                }
                let blocker = slot.and_then(|s| s.locks.row_blocker(id, mode));
                if let Some(b) = blocker.filter(|_| !queues) {
                    self.cancel_wait(id);
                    return Ok(match self.has_voted(b) {
                        true => self.wait_for_commit(id, b),
                        false => Step::Done(Current::Held),
                    });
                }
                let place = self.keys.enter_at(&at, look);
                if let Some(blocker) = blocker {
                    return Ok(self.wait_for(id, place, mode, blocker));
                }
                break place;
            };
            // The move's own commit wrote the new key last: what follows is later.
            let to = match self.moves.to.get(&(Box::from(&*at), next)) {
                Some(to) => to.clone(),
                None if self.is_deleted(&at, next) => None,
                None => Some(Box::from(&*at)),
            };
            // A waiter is told so sooner than by Postgres, which goes on waiting for later
            // holders (FR-X1).
            if self.txns[&id].opts.isolation >= Isolation::RepeatableRead {
                let error = match to {
                    Some(_) => TxnError::SerializationFailure,
                    None => TxnError::ConcurrentDelete,
                };
                return Err(self.fail(id, error));
            }
            if to.as_deref().is_some_and(<[u8]>::is_empty) {
                return Err(self.fail(id, TxnError::MovedAway));
            }
            // One that moved and was deleted in the same commit is gone too.
            let Some(to) = to.filter(|to| !self.is_deleted(to, next)) else {
                self.cancel_wait(id);
                return Ok(Step::Done(Current::Deleted));
            };
            (changed, seen, at) = (true, next, Cow::Owned(to.into_vec()));
        };
        self.stop_waiting(id, locked, mode);
        self.hold(id, locked, mode)?;
        Ok(Step::Done(if changed {
            Current::Changed(at.into())
        } else {
            Current::Same
        }))
    }

    /// Whether the row under `key` is the version that `view` sees, and nobody is changing it.
    pub fn is_as_seen(&self, id: TxnId, view: View, key: &[u8]) -> bool {
        let slot = self.keys.find(key).map(|at| &self.keys[at]);
        if slot.is_some_and(|s| s.writers().iter().any(|w| w.txn != id)) {
            return false;
        }
        match self.own_newest(id, slot, key) {
            Some(own) if own as usize >= view.mark => false,
            // Its lock has kept others from the key since.
            Some(own) if self.txns[&id].writes.get_at(own, view.mark).is_some() => true,
            _ => self.changed_after(key, view.ts, LockMode::Update).is_none(),
        }
    }

    /// Whether a commit that `view` does not see changed the row under `key`: from REPEATABLE READ on
    /// [`Engine::lock_current`] then fails the transaction, unless that wrote the row itself since.
    pub fn is_changed_since(&self, view: View, key: &[u8], mode: LockMode) -> bool {
        self.changed_after(key, view.ts, mode).is_some()
    }

    /// The first commit after `seen` that changed what a lock of `key` in `mode` is for: FOR KEY
    /// SHARE is for the row's keys only, which most updates leave alone.
    pub(super) fn changed_after(
        &self,
        key: &[u8],
        seen: Timestamp,
        mode: LockMode,
    ) -> Option<Timestamp> {
        let next = self.data.first_after(key, seen)?;
        if mode != LockMode::KeyShare {
            return Some(next);
        }
        let gone = self.data.first_delete_from(key, next);
        let moved = self.moves.first_from(key, next);
        gone.into_iter().chain(moved).min()
    }

    fn is_deleted(&self, key: &[u8], ts: Timestamp) -> bool {
        self.data.held(key, ts).is_none_or(|v| v.value.is_none())
    }

    /// Tells the engine that an `UPDATE` of `id` gave the row under `old` the key `new`: it
    /// wrote both, and nothing since: a later row may take `old`, and its insert says so by
    /// itself. An update that keeps the primary key but changes another unique column is noted
    /// too, with `new` the same as `old`: FOR KEY SHARE counts it as a change, as Postgres does
    /// for every key a foreign key could name. With `new` empty the row is in another partition now, as
    /// Postgres marks a row that an update takes there: whoever comes for it later is told
    /// ([`TxnError::MovedAway`]). Charged against `max_write_bytes`.
    pub fn note_move(&mut self, id: TxnId, old: &[u8], new: &[u8]) -> Result<(), TxnError> {
        self.moved(id, old, Some(new))
    }

    fn moved(&mut self, id: TxnId, old: &[u8], new: Option<&[u8]>) -> Result<(), TxnError> {
        let txn = self.active(id)?;
        let at = txn.writes.len();
        txn.moves.push((at, Box::from(old), new.map(Box::from)));
        txn.lock_bytes += move_bytes(old, new);
        self.charge(id)
    }

    /// Bytes the leader holds for moved rows: they count against the memtable's cap.
    pub fn moved_bytes(&self) -> usize {
        self.moves.bytes
    }

    /// Records a commit's moves for waiters whose view is older, each row's from its key before
    /// the transaction to its key after it.
    pub(super) fn record_moves(&mut self, moves: Vec<Move>, ts: Timestamp) {
        if moves.is_empty() {
            return self.prune_moves();
        }
        // Current key to the key before the transaction, none for a row it inserted itself: a
        // row that leaves a key whose first row already left. One row holds a key at a time.
        let mut origin: BTreeMap<Box<[u8]>, Option<Box<[u8]>>> = BTreeMap::new();
        let mut vacated: BTreeSet<Box<[u8]>> = BTreeSet::new();
        let (mut ended, mut away) = (Vec::new(), Vec::new());
        for (_, old, new) in moves {
            let first = match origin.remove(&old) {
                Some(first) => first,
                None => vacated.insert(old.clone()).then_some(old),
            };
            match new {
                Some(new) if new.is_empty() => away.extend(first),
                Some(new) => _ = origin.insert(new, first),
                None => ended.extend(first),
            }
        }
        for old in ended {
            self.moves.insert(old, ts, None);
        }
        for old in away {
            self.moves.insert(old, ts, Some(Box::default()));
        }
        for (new, old) in origin {
            if let Some(old) = old {
                self.moves.insert(old, ts, Some(new));
            }
        }
        self.prune_moves();
    }

    /// Drops the moves every open transaction's snapshot and every pinned view has seen. A
    /// transaction with no snapshot yet takes one above every commit.
    pub(super) fn prune_moves(&mut self) {
        if self.moves.order.is_empty() {
            return;
        }
        let oldest = self.oldest_view().into_iter();
        let oldest = oldest.chain(self.moves_kept_from()).min();
        self.moves.prune(oldest.unwrap_or(Timestamp::MAX));
    }
}
