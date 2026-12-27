//! Waits: the queue a transaction stands in, readers behind a commit on its way, deadlocks.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;

use super::Engine;
use crate::keys::{KeyId, Slot, Writer};
use crate::lock::Walk;
use crate::txn::Waiting;
use crate::{LockMode, Step, TxnError, TxnId};

impl Engine {
    /// Takes `id` out of the queue it waits in, if any: the caller gave the wait up.
    pub fn cancel_wait(&mut self, id: TxnId) {
        if let Some(w) = self.txns.get_mut(&id).and_then(|t| t.waiting.take()) {
            self.keys[w.key].locks.dequeue(id, false, &mut self.woken);
            self.keys.tidy(w.key);
        }
    }

    /// `id` waits for `mode` on `key`, which `blocker` keeps from it, and for nothing else.
    pub(super) fn wait_for<T>(
        &mut self,
        id: TxnId,
        key: KeyId,
        mode: LockMode,
        blocker: TxnId,
    ) -> Step<T> {
        self.wait_as((id, false), key, mode, blocker)
    }

    /// The same, standing `aside` or in line.
    pub(super) fn wait_as<T>(
        &mut self,
        (id, aside): (TxnId, bool),
        key: KeyId,
        mode: LockMode,
        blocker: TxnId,
    ) -> Step<T> {
        let txn = self.txns.get_mut(&id).expect("active");
        match &txn.waiting {
            Some(w) if (w.key, w.mode, w.aside) == (key, mode, aside) => {
                return Step::Wait(blocker);
            }
            Some(w) if w.key != key => self.cancel_wait(id),
            _ => {}
        }
        self.keys[key].locks.enqueue(id, mode, aside);
        self.waits = self.waits.wrapping_add(1);
        let txn = self.txns.get_mut(&id).expect("active");
        txn.waiting = Some(Waiting {
            key,
            mode,
            aside,
            number: self.waits,
        });
        Step::Wait(blocker)
    }

    /// `id` gets `mode` on `key` next: it no longer waits, for it or for what it asked before.
    #[inline]
    pub(super) fn stop_waiting(&mut self, id: TxnId, key: KeyId, mode: LockMode) {
        let txn = self.txns.get_mut(&id).expect("active");
        if let Some(w) = txn.waiting.take() {
            let granted = w.key == key && w.mode == mode;
            let locks = &mut self.keys[w.key].locks;
            locks.dequeue(id, granted, &mut self.woken);
            if w.key != key {
                self.keys.tidy(w.key);
            }
        }
    }

    /// `id` ends without a commit: gives up every key it `touched`, and tells who waited.
    pub(super) fn leave(&mut self, id: TxnId, touched: &[KeyId]) {
        for &key in touched {
            let slot = &mut self.keys[key];
            slot.unwrite(id, &mut self.woken);
            slot.locks.release(id, None, &mut self.woken);
            self.keys.tidy(key);
        }
        self.woken
            .extend(self.read_waits.remove(&id).unwrap_or_default());
    }

    /// The writers of `key` that have not ended.
    #[inline]
    pub(super) fn writers(&self, key: &[u8]) -> &[Writer] {
        self.keys
            .find(key)
            .map_or(&[], |at| self.keys[at].writers())
    }

    /// `id`'s own write of `key` that is newest among its first `mark`: `Some(None)` is a delete.
    #[inline]
    pub(super) fn own_write(&self, id: TxnId, key: &[u8], mark: usize) -> Option<Option<&[u8]>> {
        let writes = &self.txns[&id].writes;
        if writes.is_empty() {
            return None;
        }
        let slot = self.keys.find(key).map(|at| &self.keys[at]);
        writes.get_at(self.own_newest(id, slot, key)?, mark)
    }

    /// Where `id`'s newest write of `key`, whose place is `slot`, is among its writes.
    #[inline]
    pub(super) fn own_newest(&self, id: TxnId, slot: Option<&Slot>, key: &[u8]) -> Option<u32> {
        let known = slot.and_then(|s| s.write_of(id));
        known.or_else(|| self.txns[&id].writes.fresh(key))
    }

    /// A writer of `key` whose commit or prepare is in the log at or below `ts`: a reader must
    /// wait for what becomes of it.
    pub(super) fn committing_below(&self, writers: &[Writer], ts: Timestamp) -> Option<TxnId> {
        writers.iter().map(|w| w.txn).find(|w| {
            let logged = self.txns.get(w).and_then(|t| t.state.logged());
            logged.is_some_and(|(at, _)| at <= ts)
        })
    }

    /// [`Engine::committing_below`] of `key`'s writers, those too that wrote it with
    /// [`Engine::write_fresh`].
    #[inline]
    pub(super) fn committing_at(&self, key: &[u8], ts: Timestamp) -> Option<TxnId> {
        let writer = self.committing_below(self.writers(key), ts);
        if writer.is_some() || self.unplaced.is_empty() {
            return writer;
        }
        self.unplaced.iter().copied().find(|w| {
            let logged = self.txns.get(w).and_then(|t| t.state.logged());
            logged.is_some_and(|(at, writes)| {
                at <= ts && writes.binary_search_by(|(k, _)| (**k).cmp(key)).is_ok()
            })
        })
    }

    /// A committing writer of a key in the range at or below `ts`, not `id`: found among the
    /// records in the log, whose writes are in key order, not among every buffered key.
    pub(super) fn committing_in(
        &self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> Option<TxnId> {
        self.committing.iter().copied().find(|w| {
            let Some((commit_ts, writes)) = self.txns.get(w).and_then(|t| t.state.logged()) else {
                return false;
            };
            if *w == id || commit_ts > ts {
                return false;
            }
            let at = writes.partition_point(|(k, _)| match start {
                Bound::Included(s) => **k < *s,
                Bound::Excluded(s) => **k <= *s,
                Bound::Unbounded => false,
            });
            writes.get(at).is_some_and(|(k, _)| match end {
                Bound::Included(e) => **k <= *e,
                Bound::Excluded(e) => **k < *e,
                Bound::Unbounded => true,
            })
        })
    }

    /// Waits for a commit that is on its way with writes in `range`: its client may have been told of one of
    /// several groups before this group is.
    pub fn wait_for_commits(&mut self, id: TxnId, range: &KeyRange) -> Step<()> {
        let start = Bound::Included(&range.start[..]);
        let end = range.end.as_deref();
        let end = end.map_or(Bound::Unbounded, Bound::Excluded);
        match self.committing_in(id, start, end, Timestamp::MAX) {
            Some(writer) => self.wait_for_commit(id, writer),
            None => Step::Done(()),
        }
    }

    pub(super) fn wait_for_commit<T>(&mut self, id: TxnId, writer: TxnId) -> Step<T> {
        let readers = self.read_waits.entry(writer).or_default();
        if !readers.contains(&id) {
            readers.push(id);
        }
        Step::Wait(writer)
    }

    /// Called when a waiter's `deadlock_timeout` expires: if its wait closes
    /// a cycle, it fails with `40P01`, as the waiter does in Postgres.
    pub fn check_deadlock(&mut self, id: TxnId) -> Result<(), TxnError> {
        if self.behind(id, false, &mut 0).back {
            return Err(self.fail(id, TxnError::Deadlock));
        }
        Ok(())
    }

    /// Whom `id` waits for, through others or not, by the shortest ways. Unless `whole`, it stops
    /// once one leads back to `id`. `work` grows by the locks and waits looked at: each queue is
    /// gone through once for each mode, however many wait in it.
    pub(crate) fn behind(&self, id: TxnId, whole: bool, work: &mut usize) -> Behind {
        let mut all = Behind::default();
        let mut walks: BTreeMap<KeyId, Walk<'_>> = BTreeMap::new();
        let mut next = VecDeque::from([id]);
        while let Some(t) = next.pop_front() {
            *work += 1;
            let Some(w) = self.waiting(t) else {
                all.ends.push(t);
                continue;
            };
            let walk = walks.entry(w.key).or_insert_with(|| {
                let walk = self.keys[w.key].locks.walk();
                *work += walk.len();
                walk
            });
            let holds = self.keys[w.key].locks.holds(t);
            // Its own look left `id` out, if it waits for what it holds: it is asked for by name.
            let id_holds = self.keys[w.key].locks.holds(id);
            all.back |= t != id && walk.waits_for(t, w.mode, holds, id, id_holds);
            if all.back && !whole {
                break;
            }
            *work += walk.blockers(t, w.mode, holds, |b| {
                if b != id {
                    all.from.entry(b).or_insert_with(|| {
                        next.push_back(b);
                        t
                    });
                }
            });
        }
        all
    }

    /// The way to `last`, which `b` reached.
    pub(crate) fn way(&self, b: &Behind, last: TxnId) -> Chain {
        let mut waits = Vec::new();
        let mut at = last;
        while let Some(&t) = b.from.get(&at) {
            waits.push((t, self.waiting(t).expect("reached through it").number));
            at = t;
        }
        waits.reverse();
        Chain { waits, last }
    }

    fn waiting(&self, id: TxnId) -> Option<&Waiting> {
        self.txns.get(&id)?.waiting.as_ref()
    }

    /// The number of the wait `id` is in.
    pub(crate) fn wait_of(&self, id: TxnId) -> Option<u32> {
        Some(self.waiting(id)?.number)
    }

    /// Whether everyone in `c` is still in the same wait, for the next.
    pub(crate) fn still_waits(&self, c: &Chain) -> bool {
        let next = c.waits.iter().skip(1).map(|(t, _)| *t).chain([c.last]);
        c.waits.iter().zip(next).all(|(&(t, number), next)| {
            let w = self.waiting(t).filter(|w| w.number == number);
            w.is_some_and(|w| {
                let mut all = self.keys[w.key].locks.blockers(t, w.mode);
                all.any(|b| b == next)
            })
        })
    }

    /// `id` is the victim of a deadlock over groups.
    pub(crate) fn fail_deadlock(&mut self, id: TxnId) {
        self.fail(id, TxnError::Deadlock);
    }
}

/// Whom a transaction waits for, through others or not.
#[derive(Debug, Default)]
pub(crate) struct Behind {
    /// Who was reached, and through whom.
    pub from: BTreeMap<TxnId, TxnId>,
    /// Those of them that wait for nobody here.
    pub ends: Vec<TxnId>,
    /// Whether it waits for itself.
    pub back: bool,
}

/// Transactions of one leader that wait each for the next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    /// Each with the number of its wait.
    pub waits: Vec<(TxnId, u32)>,
    /// Whom the last of them waits for.
    pub last: TxnId,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use pscale_sim::Entropy;

    use super::*;
    use crate::{BeginOptions, Isolation, Settings};

    /// Whom `id` waits for, itself too if so, and those of them that wait for nobody.
    fn slow(e: &Engine, id: TxnId) -> (BTreeSet<TxnId>, BTreeSet<TxnId>) {
        let (mut seen, mut ends, mut next) = (BTreeSet::new(), BTreeSet::new(), vec![id]);
        while let Some(t) = next.pop() {
            match e.waiting(t) {
                None => drop(ends.insert(t)),
                Some(w) => {
                    let all = e.keys[w.key].locks.blockers(t, w.mode);
                    next.extend(all.filter(|b| seen.insert(*b)));
                }
            }
        }
        (seen, ends)
    }

    #[test]
    fn a_walk_finds_what_every_lock_looked_at_finds() {
        let modes = [
            LockMode::KeyShare,
            LockMode::Share,
            LockMode::NoKeyUpdate,
            LockMode::Update,
        ];
        let (mut cycles, mut ways) = (0, 0);
        for seed in 0..2_000 {
            let mut r = Entropy::new(seed);
            let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
            let ids: Vec<_> = (0..2 + r.below(8))
                .map(|_| e.begin(BeginOptions::new(Isolation::ReadCommitted)))
                .collect();
            for _ in 0..r.below(40) {
                let id = ids[r.below(ids.len() as u64) as usize];
                let (key, mode) = (
                    [0, 0, 0, 0, 0, 0, 0, 1, r.below(4) as u8],
                    modes[r.below(4) as usize],
                );
                if e.wait_of(id).is_none() {
                    let _ = e.lock_object(id, &key, mode);
                }
            }
            for id in ids.iter().filter(|id| e.wait_of(**id).is_some()) {
                let (mut seen, ends) = slow(&e, *id);
                let b = e.behind(*id, true, &mut 0);
                assert_eq!(b.back, seen.remove(id), "seed {seed}: {id}");
                assert_eq!(b.back, e.behind(*id, false, &mut 0).back, "seed {seed}");
                assert!(b.from.keys().eq(&seen), "seed {seed}: {id}");
                assert_eq!(BTreeSet::from_iter(b.ends.iter().copied()), ends);
                for to in seen {
                    let way = e.way(&b, to);
                    assert_eq!((way.waits[0].0, way.last), (*id, to), "seed {seed}");
                    assert!(e.still_waits(&way), "seed {seed}: {way:?}");
                    ways += 1;
                }
                cycles += usize::from(b.back);
            }
        }
        assert!(cycles > 500 && ways > 500, "{cycles} and {ways}");
    }

    /// A row that many wait for costs each search one look at its queue.
    #[test]
    fn a_long_queue_is_gone_through_once() {
        let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
        let key = [0, 0, 0, 0, 0, 0, 0, 1, 1];
        let mut last = 0;
        for _ in 0..1_000 {
            last = e.begin(BeginOptions::new(Isolation::ReadCommitted));
            let _ = e.lock_object(last, &key, LockMode::Update);
        }
        let mut work = 0;
        assert_eq!(e.behind(last, true, &mut work).ends.len(), 1);
        // Each transaction, each waiter, and once whoever is before the last.
        assert_eq!(work, 1_000 + 999 + 999);
    }
}
