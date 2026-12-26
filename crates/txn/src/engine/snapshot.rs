//! Snapshots taken in another group (decision OQ-65). This one may see such a snapshot when it
//! is old already, and conflicts are looked for in memory, which keeps only what the snapshots it
//! knows of need: one too old to check is refused, never answered wrongly.

use pscale_clock::{Hlc, Timestamp};

use super::{Base, Engine, Memory, Now};
use crate::{TxnError, TxnId};

impl Engine {
    /// Gives `id` the snapshot `ts` for its reads of database `db`, taken where the transaction
    /// began, or for this statement at READ COMMITTED. From here on this group keeps what the
    /// snapshot needs. [`Memory::Below`]: the files of a bucket are not known yet; load them and
    /// ask again. [`TxnError::SnapshotTooOld`]: `id` is as it was. To be asked for
    /// each database before it is read.
    pub fn snapshot_at(
        &mut self,
        id: TxnId,
        db: u64,
        ts: Timestamp,
    ) -> Result<Memory<()>, TxnError> {
        self.active(id)?;
        // Three times the largest error a serving node may have, 80% of `max_offset`.
        if ts > self.ahead(24) && !self.is_ssi(id) {
            return Err(self.fail(id, TxnError::ClockTooFar));
        }
        self.take_snapshot(id, db, ts)
    }

    /// [`snapshot_at`](Self::snapshot_at) for the snapshot of another transaction that began in this
    /// group, whatever the clocks say meanwhile, if `id` has not [read](Self::has_read). False if none
    /// here can have had one so late, and `id` is as it was.
    pub fn snapshot_of(
        &mut self,
        id: TxnId,
        db: u64,
        ts: Timestamp,
    ) -> Result<Memory<bool>, TxnError> {
        self.active(id)?;
        if ts > self.hlc.last() {
            return Ok(Memory::Has(false));
        }
        Ok(self.take_snapshot(id, db, ts)?.map(|()| true))
    }

    /// Whether `id` has a snapshot or has written, which taking a lock alone does not do.
    pub fn has_read(&mut self, id: TxnId) -> Result<bool, TxnError> {
        let txn = self.active(id)?;
        Ok(txn.snapshot.is_some() || !txn.writes.is_empty())
    }

    fn take_snapshot(&mut self, id: TxnId, db: u64, ts: Timestamp) -> Result<Memory<()>, TxnError> {
        let opts = self.active(id)?.opts;
        self.reached(db);
        if self.is_ssi(id) {
            return Err(self.fail(id, TxnError::SerializableAcrossGroups));
        }
        // A READ ONLY transaction has no conflicts to look for.
        let looks = !opts.read_only;
        let buckets = self.data.of_db(db);
        if let Some(b) = buckets.iter().find(|b| b.is_unknown()) {
            return Ok(Memory::Below(Base {
                bucket: b.id,
                files: None,
                ts,
            }));
        }
        let whole = buckets.iter().map(|b| b.whole_from(looks));
        let moves = looks.then(|| self.moves.known_from());
        if whole.chain(moves).any(|from| ts < from) {
            return Err(TxnError::SnapshotTooOld);
        }
        // Later commits here are above it.
        self.raise_floor(ts);
        self.txns.get_mut(&id).expect("active").snapshot = Some(ts);
        Ok(Memory::Has(()))
    }

    /// The snapshot of a transaction of the spread database `db` that begins here now: the clock's
    /// latest time, or what memory and the files can still answer if that is later.
    pub(super) fn newest_snapshot(&mut self, id: TxnId, db: u64) -> Timestamp {
        self.reached(db);
        let looks = !self.txns[&id].opts.read_only;
        let whole = self.data.of_db(db).iter().map(|b| b.whole_from(looks));
        let moves = looks.then(|| self.moves.known_from());
        let now = Timestamp::from_parts(self.now.as_nanos() / 1_000, 0);
        let ts = whole.chain(moves).fold(now, Timestamp::max);
        // Later commits here are above it.
        self.raise_floor(ts);
        ts
    }

    /// How many writes `id` has made here, for [`View::at`](crate::View::at).
    pub fn mark(&mut self, id: TxnId) -> Result<usize, TxnError> {
        Ok(self.active(id)?.writes.len())
    }

    /// The oldest snapshot `txn.snapshot_keep` keeps things for, seen here or not.
    pub(super) fn kept_from(&self) -> Option<Timestamp> {
        let keep = self.settings.snapshot_keep;
        if keep.is_zero() || !self.has_spread() {
            return None;
        }
        let now = Hlc::new(self.settings.max_offset).now(&Now(self.now));
        let keep = u64::try_from(keep.as_micros()).unwrap_or(u64::MAX);
        Some(Timestamp::from_parts(now.micros().saturating_sub(keep), 0))
    }

    /// The same for versions in memory: none once committed data is at half its bound, since a
    /// commit is worth more than a snapshot that may never come.
    pub(super) fn versions_kept_from(&self) -> Option<Timestamp> {
        let roomy = self.data.bytes() <= self.settings.memtable_max_bytes / 2;
        self.kept_from().filter(|_| roomy)
    }

    /// The same for moved rows and the bound of all memory.
    pub(super) fn moves_kept_from(&self) -> Option<Timestamp> {
        let roomy = self.memory_bytes() <= self.settings.max_memory_bytes / 2;
        self.kept_from().filter(|_| roomy)
    }
}
