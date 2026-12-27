//! A transaction's part in a group that this node leads, whoever asks: the session's own
//! transaction where that is on this node too, or [`serve`](super::serve) for one elsewhere.

use std::future::{Future, poll_fn};
use std::ops::Bound;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;
use pscale_txn::{
    BeginOptions, Branch, Current, Engine, IfHeld, Insert, LockMode, RowOp, RowOps, RowsStop,
    Stake, Step, TxnError, View,
};

use super::said::{Opening, Point, Sought, Tell};
use crate::carry::Others;
use crate::pin::Pin;
use crate::store::Store;
use crate::txn::Txn;
use crate::wait::Waits;
use crate::{Chunk, Ended, StoreError, Weight};

/// The part.
pub(crate) struct Hosted {
    txn: Arc<Txn>,
    db: u64,
    read_only: bool,
    branch: Branch,
    seen: Mutex<Seen>,
}

/// What it knows of the session's statements.
#[derive(Default)]
struct Seen {
    /// The snapshot it reads at.
    ts: Timestamp,
    /// How many writes were made here before the first one of a statement: by the number of the
    /// view that was the newest then, ascending, as are the counts.
    marks: Vec<(u64, usize)>,
    /// The session's savepoints, and what each is here.
    saves: Vec<(u32, u32)>,
    /// Views that outlive their statement. One of a snapshot that was never read at here is not kept
    /// readable yet.
    pins: Vec<(Point, Option<Pin>)>,
}

impl Seen {
    /// How many of the writes here `seq`, a view of the session's, sees.
    fn mark(&self, seq: u64) -> usize {
        let at = self.marks.partition_point(|(s, _)| *s < seq);
        self.marks.get(at).map_or(usize::MAX, |(_, mark)| *mark)
    }

    /// The first write of the statement whose newest view is `seq` comes after `mark` others.
    fn writes(&mut self, seq: u64, mark: usize) {
        // What a rollback undid no view that is still of use saw a part of.
        while self.marks.pop_if(|(_, m)| *m > mark).is_some() {}
        match self.marks.last_mut() {
            Some(last) if last.1 == mark => last.0 = seq,
            _ => self.marks.push((seq, mark)),
        }
    }
}

impl Hosted {
    pub(crate) fn open(store: &Store, how: Opening) -> Result<Self, StoreError> {
        let opts = BeginOptions {
            read_only: how.read_only,
            spread: Some(how.db),
            ..BeginOptions::new(how.isolation)
        };
        let (txn, branch) = store.begin_part(how.name, opts, how.limits)?;
        let part = Self {
            txn: Arc::new(txn),
            db: how.db,
            read_only: how.read_only,
            branch,
            seen: Mutex::default(),
        };
        for s in how.saves {
            part.tell(Tell::Savepoint(s))?;
        }
        for p in how.pins {
            part.tell(Tell::Pin(p))?;
        }
        Ok(part)
    }

    pub(crate) fn branch(&self) -> Branch {
        self.branch
    }

    pub(super) fn txn(&self) -> &Arc<Txn> {
        &self.txn
    }

    pub(super) fn db(&self) -> u64 {
        self.db
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Follows the session to the statement whose newest view is `now`, before an operation of it.
    pub(crate) async fn follow(&self, now: Point) -> Result<(), StoreError> {
        let wanted = {
            let seen = self.seen();
            if seen.ts == now.ts && seen.pins.iter().all(|(_, pin)| pin.is_some()) {
                return Ok(());
            }
            let new = seen.pins.iter().filter(|(_, pin)| pin.is_none());
            new.map(|(p, _)| *p).collect::<Vec<_>>()
        };
        for p in wanted {
            // One that is too old here is refused when it is read by.
            let kept = match self.read_at(p.ts).await {
                Ok(()) => Some(self.txn.pin(View::at(p.ts, 0, self.read_only))?),
                Err(StoreError::Txn(TxnError::SnapshotTooOld)) => None,
                Err(e) => return Err(e),
            };
            let mut seen = self.seen();
            match (seen.pins.iter_mut()).find(|(q, pin)| *q == p && pin.is_none()) {
                Some(at) if kept.is_some() => at.1 = kept,
                _ => seen.pins.retain(|(q, pin)| *q != p || pin.is_some()),
            }
        }
        if now.ts != Timestamp::ZERO {
            self.read_at(now.ts).await?;
        }
        Ok(())
    }

    async fn read_at(&self, ts: Timestamp) -> Result<(), StoreError> {
        let read = |e: &mut Engine, id| Ok(Step::Done(e.snapshot_at(id, self.db, ts)?));
        self.txn.ask(Waits::Commit, read).await?;
        self.seen().ts = ts;
        Ok(())
    }

    /// What `p` sees here.
    pub(super) fn view(&self, p: Point) -> Result<View, StoreError> {
        let seen = self.seen();
        if p.ts != seen.ts && !seen.pins.iter().any(|(q, _)| q.ts == p.ts) {
            return Err(TxnError::SnapshotTooOld.into());
        }
        Ok(View::at(p.ts, seen.mark(p.seq), self.read_only))
    }

    /// Before a write of the statement whose newest view is `now`.
    pub(super) fn writes(&self, now: Point) -> Result<(), StoreError> {
        if (self.seen().marks.last()).is_none_or(|(seq, _)| *seq != now.seq) {
            let mark = self.txn.alone(Engine::mark)?;
            self.seen().writes(now.seq, mark);
        }
        Ok(())
    }

    pub(crate) async fn read<R>(
        &self,
        view: Point,
        key: &[u8],
        f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        self.txn.read(self.view(view)?, key, f).await
    }

    pub(crate) async fn read_many(
        &self,
        view: Point,
        keys: &[&[u8]],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        self.txn.read_many(self.view(view)?, keys, chunk).await
    }

    pub(crate) async fn scan_many(
        &self,
        view: Point,
        ranges: &[KeyRange],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        self.txn.scan_many(self.view(view)?, ranges, chunk).await
    }

    pub(crate) async fn read_latest<R>(
        &self,
        key: &[u8],
        f: impl FnMut(Option<&[u8]>) -> R,
    ) -> Result<R, StoreError> {
        self.txn.read_latest(key, f).await
    }

    pub(crate) fn wrote(&self, key: &[u8]) -> Result<bool, StoreError> {
        self.txn.wrote(key)
    }

    /// A chunk of the rows that `view` sees, or of the newest.
    pub(crate) async fn scan(
        &self,
        view: Option<Point>,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        match view {
            Some(v) => self.txn.scan(self.view(v)?, start, end, chunk).await,
            None => self.txn.scan_latest(start, end, chunk).await,
        }
    }

    /// [`Txn::tail`].
    pub(crate) async fn tail(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        keys: usize,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        self.txn.tail(start, end, keys).await
    }

    /// [`Txn::weigh`].
    pub(crate) async fn weigh(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Option<Weight> {
        self.txn.weigh(start, end).await
    }

    /// [`Txn::size`].
    pub(crate) async fn size(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<u64, StoreError> {
        self.txn.size(start, end).await
    }

    pub(crate) async fn lock_object(&self, key: &[u8], mode: LockMode) -> Result<(), StoreError> {
        self.txn.lock_object(key, mode).await
    }

    pub(crate) async fn lock_object_aside(
        &self,
        key: &[u8],
        mode: LockMode,
    ) -> Result<(), StoreError> {
        self.txn.lock_object_aside(key, mode).await
    }

    pub(crate) async fn try_lock_object(
        &self,
        key: &[u8],
        mode: LockMode,
    ) -> Result<bool, StoreError> {
        self.txn.try_lock_object(key, mode).await
    }

    pub(crate) fn merges_are_late(&self) -> bool {
        self.txn.store.merges_are_late()
    }

    /// [`Txn::lock_newest`], and what is under a `row` at a view that was taken before: none if that
    /// view may not do for a statement that has the lock, because it is older than the version found or
    /// than what the lock was waited for, or too old to be read. The row is locked too if that is asked
    /// for, nobody has to be waited for, and it is as the view shows it: whether it is.
    pub(crate) async fn lock_newest(
        &self,
        (key, mode): (&[u8], LockMode),
        now: Point,
        row: Option<Sought<'_>>,
    ) -> Result<(Timestamp, Option<(Option<Vec<u8>>, bool)>), StoreError> {
        let mut lock = pin!(self.txn.lock_newest(key, mode));
        let at_once = poll_fn(|cx| Poll::Ready(lock.as_mut().poll(cx))).await;
        let newest = match at_once {
            Poll::Ready(newest) => newest?,
            Poll::Pending => return Ok((lock.await?, None)),
        };
        let Some(Sought { key, view, lock }) = row.filter(|r| newest <= r.view.ts) else {
            return Ok((newest, None));
        };
        let read = async {
            self.follow(now).await?;
            self.read(view, key, |v| v.map(<[u8]>::to_vec)).await
        };
        match read.await {
            Err(StoreError::Txn(TxnError::SnapshotTooOld)) => Ok((newest, None)),
            r => {
                let row = r?;
                let locked = match lock.filter(|_| row.is_some()) {
                    Some(mode) => self.lock_at_once(view, key, mode)?,
                    None => false,
                };
                Ok((newest, Some((row, locked))))
            }
        }
    }

    /// Locks the row under `key` if it is as `view` shows it and nobody has to be waited for. If it is
    /// not, that is for the statement to find when it writes: it may have another error to say first.
    fn lock_at_once(&self, view: Point, key: &[u8], mode: LockMode) -> Result<bool, StoreError> {
        let view = self.view(view)?;
        let mut ops = RowOps::default();
        ops.push(RowOp::Lock(key, mode));
        // In one turn, or it could be changed in between.
        let locks = |e: &mut Engine| match e.is_changed_since(view, key, mode) {
            true => RowsStop::Alone,
            false => e.run_rows(self.txn.id(), view, &ops, (0, 1), None).1,
        };
        match self.txn.store.with(locks) {
            Ok(RowsStop::Failed(e)) => Err(e.into()),
            Ok(stop) => Ok(stop == RowsStop::Done),
            // Another will have to wait for the leader to serve.
            Err(StoreError::NotServing) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn lock_current(
        &self,
        view: Point,
        key: &[u8],
        mode: LockMode,
    ) -> Result<Current, StoreError> {
        self.txn.lock_current(self.view(view)?, key, mode).await
    }

    pub(crate) async fn refer(
        &self,
        view: Point,
        key: &[u8],
        heap: Option<u32>,
    ) -> Result<bool, StoreError> {
        self.txn.refer(self.view(view)?, key, heap).await
    }

    pub(crate) async fn insert_unique(
        &self,
        now: Point,
        key: &[u8],
        value: &[u8],
    ) -> Result<Insert, StoreError> {
        self.writes(now)?;
        self.txn.insert_unique(key, value).await
    }

    pub(crate) fn write(
        &self,
        now: Point,
        key: &[u8],
        value: Option<&[u8]>,
    ) -> Result<(), StoreError> {
        self.writes(now)?;
        self.txn.write(key, value)
    }

    pub(crate) fn note_move(&self, old: &[u8], new: &[u8]) -> Result<(), StoreError> {
        self.txn.note_move(old, new)
    }

    pub(crate) async fn run_rows(
        &self,
        (now, view): (Point, Point),
        ops: &RowOps,
        from: usize,
    ) -> (usize, Result<(), StoreError>) {
        match self.writes(now).and_then(|()| self.view(view)) {
            Ok(v) => self.txn.run_rows(v, ops, from).await,
            Err(e) => (from, Err(e)),
        }
    }

    pub(crate) async fn lock_rows(
        &self,
        view: Point,
        ops: &RowOps,
        how: (IfHeld, usize),
    ) -> Result<Vec<Current>, StoreError> {
        self.txn.lock_rows(self.view(view)?, ops, how).await
    }

    /// What needs no answer.
    pub(crate) fn tell(&self, what: Tell) -> Result<(), StoreError> {
        match what {
            Tell::Savepoint(s) => {
                let here = self.txn.savepoint()?;
                self.seen().saves.push((s, here));
            }
            Tell::RollbackTo(s) => {
                let mut seen = self.seen();
                let at = seen.saves.iter().position(|(o, _)| *o == s);
                let at = at.ok_or(TxnError::NoSuchSavepoint)?;
                self.txn.rollback_to(seen.saves[at].1)?;
                seen.saves.truncate(at + 1);
            }
            Tell::Release(s) => {
                let mut seen = self.seen();
                let at = seen.saves.iter().position(|(o, _)| *o == s);
                let at = at.ok_or(TxnError::NoSuchSavepoint)?;
                self.txn.release(seen.saves[at].1)?;
                seen.saves.truncate(at);
            }
            Tell::Fail => {
                self.txn.fail_statement()?;
            }
            Tell::Pin(p) => {
                let now = self.seen().ts;
                let kept = (p.ts == now)
                    .then(|| self.txn.pin(View::at(p.ts, 0, self.read_only)))
                    .transpose()?;
                self.seen().pins.push((p, kept));
            }
            Tell::Unpin(p) => {
                let mut seen = self.seen();
                let at = seen.pins.iter().position(|(q, _)| *q == p);
                let gone = at.map(|at| seen.pins.swap_remove(at));
                drop(seen);
                drop(gone);
            }
            Tell::Limits(limits) => self.txn.set_limits(limits),
            Tell::Cancel(_) | Tell::Leave(_) => {}
        }
        Ok(())
    }

    /// What it has to be committed ([`pscale_txn::Replica::takes_part`]).
    pub(crate) async fn holds(&self) -> Result<Stake, StoreError> {
        let holds = || self.txn.store.takes_part(&self.branch);
        self.txn.store.once_it_serves(holds).await
    }

    /// So many writes that nobody waits for are done, and why one failed ([`pscale_txn::Replica::arrived`]).
    pub(crate) fn arrived(&self, writes: u64, failed: Option<StoreError>) {
        let failed = failed.map(|e| match e {
            StoreError::Txn(e) => e,
            _ => TxnError::SerializationFailure,
        });
        self.txn.store.arrived(self.branch, writes, failed);
    }

    /// Another group's leader says `m` to the part. Whether the part is still the session's: once it
    /// prepares, or failed to, the group goes on without it.
    pub(crate) fn hear(&self, m: pscale_txn::Message) -> bool {
        let store = &self.txn.store;
        store.heard(m);
        store.lock().groups[store.at]
            .replica
            .is_open_part(&self.branch)
    }

    /// `COMMIT` with `others`, the parts of other groups.
    pub(crate) async fn commit(&self, others: Vec<(Branch, u64)>) -> Result<Ended, StoreError> {
        let others = Others {
            db: self.db,
            parts: others,
            held: Vec::new(),
        };
        let others = Some(others).filter(|o| !o.parts.is_empty());
        self.txn.commit_here(others).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_sees_the_writes_made_before_it() {
        let mut s = Seen::default();
        assert_eq!(s.mark(1), usize::MAX);
        s.writes(1, 0);
        // Of the view's own statement it sees none, of the next all.
        assert_eq!((s.mark(1), s.mark(2)), (0, usize::MAX));
        s.writes(4, 3);
        assert_eq!([1, 2, 4, 5].map(|v| s.mark(v)), [0, 3, 3, usize::MAX]);
        // A statement that wrote nothing after all.
        s.writes(6, 3);
        assert_eq!([1, 5, 6, 7].map(|v| s.mark(v)), [0, 3, 3, usize::MAX]);
        // Two statements write, and are undone from the third write on.
        s.writes(8, 5);
        s.writes(9, 9);
        s.writes(12, 3);
        assert_eq!([1, 6, 12, 13].map(|v| s.mark(v)), [0, 3, 3, usize::MAX]);
        assert_eq!(s.marks.len(), 2);
    }
}
