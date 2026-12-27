//! The engine's side of the storage path (decision OQ-58): what the group's log says about its
//! buckets' files, and what a fold takes from memory.

use std::sync::Arc;

use pscale_bucket::{Frozen, Untapped, View as Files};
use pscale_clock::Timestamp;
use pscale_fold::{Installed, Logged, Work};

use super::{Engine, Now};
use crate::TxnId;

impl Engine {
    /// An id no transaction has.
    pub(crate) fn fresh_id(&mut self) -> TxnId {
        self.next_id += 1;
        self.next_id - 1
    }

    /// An entry at `index` is applied: the first one is where this node's log begins.
    pub(crate) fn log_from(&mut self, index: u64) {
        self.data.log_from.get_or_insert(index);
    }

    /// The log goes on in `term`, for every bucket.
    pub(crate) fn log_term(&mut self, term: u64) {
        let all = self.data.all_mut().iter_mut();
        all.for_each(|b| b.ledger.term(term));
    }

    /// The commits applied next are of the entry at `index`: each bucket they write to needs the
    /// log from there on.
    pub(crate) fn logged(&mut self, index: u64) {
        self.data.log_index = index;
    }

    /// The entry at `index` held a commit to `db` that this node skipped, or a prepare: it cannot
    /// tell which.
    pub(crate) fn park(&mut self, db: u64, index: u64) {
        let b = self.data.of_mut(&db.to_be_bytes());
        b.ledger.commit(index);
        let first = b.parked.map_or(index, |(first, _)| first);
        b.parked = Some((first, index));
        b.gone.clear();
        b.parts.end_taps(Untapped::Skipped);
    }

    /// The outcome of a prepare at `prepared_at` that this node may have skipped; false if it did
    /// not. Its entry stays skipped, aborted or not, since it may hold other commits, until files
    /// hold it: [`Installed::needs`] says when.
    pub(super) fn park_outcome(&mut self, db: u64, prepared_at: u64, committed: bool) -> bool {
        let b = self.data.of_mut(&db.to_be_bytes());
        let skipped = b
            .parked
            .is_some_and(|(f, l)| (f..=l).contains(&prepared_at));
        if skipped && committed {
            b.ledger.commit(prepared_at);
        }
        skipped
    }

    /// `Freeze`, logged at `index` in `term`.
    pub(crate) fn freeze(&mut self, bucket: u64, index: u64, term: u64, base: u128) {
        if let Some(b) = self.data.bucket_mut(bucket) {
            b.parts.freeze(index);
            b.ledger.freeze(index, term, base);
        }
    }

    /// `Compact`, logged at `index` in `term`.
    pub(crate) fn compact(&mut self, bucket: u64, index: u64, term: u64, base: u128, outputs: u32) {
        if let Some(b) = self.data.bucket_mut(bucket) {
            b.ledger.compact(index, term, base, outputs);
        }
    }

    /// `Installed`, logged at `index`.
    pub(crate) fn installed(&mut self, i: &Installed, index: u64) {
        self.raise_floor(i.floor);
        self.data.installed(i, index);
    }

    /// Reads of `bucket` go to `files` below memory.
    pub(crate) fn show(&mut self, bucket: u64, files: Option<Arc<Files>>) {
        self.data.show(bucket, files);
    }

    /// The files of the bucket with `key`, or the bucket whose manifest is still to be read.
    pub(crate) fn files_at(&self, key: &[u8]) -> Result<Option<Arc<Files>>, u64> {
        let b = self.data.of(key);
        if b.is_unknown() {
            return Err(b.id);
        }
        Ok(b.files().cloned())
    }

    /// Whether the manifest of `bucket` is still to be read.
    pub(crate) fn files_unknown(&self, bucket: u64) -> bool {
        self.data.bucket(bucket).is_some_and(|b| b.is_unknown())
    }

    pub(crate) fn folded(&self, bucket: u64) -> u64 {
        self.data.bucket(bucket).map_or(0, |b| b.ledger.folded())
    }

    /// What the log says of `bucket`'s folds.
    pub(crate) fn known(&self, bucket: u64) -> Logged {
        let from = self.data.log_from.unwrap_or(0);
        self.data
            .bucket(bucket)
            .map_or_else(Logged::default, |b| b.ledger.known(from))
    }

    /// Whether the data has files besides memory.
    pub(crate) fn stored(&self) -> bool {
        self.data.stored()
    }

    /// The files known are another tenure's: every read below memory asks for them anew.
    pub(crate) fn forget_files(&mut self) {
        self.data.forget_files();
    }

    /// Lets go of the memory the files cover, a leader's as far as its open snapshots allow.
    pub(crate) fn trim(&mut self, leading: bool) {
        if self.data.all().iter().any(|b| !b.parts.frozen().is_empty()) {
            let held = || {
                self.oldest_held()
                    .into_iter()
                    .chain(self.versions_kept_from())
            };
            let held = leading.then(|| held().min());
            self.data.trim(held);
        }
    }

    /// Memory let go since the last call. Freeing it takes time in proportion to its size, so
    /// the caller drops it outside its lock.
    pub fn take_gone(&mut self) -> Vec<Arc<Frozen>> {
        self.data.take_gone()
    }

    /// The buckets of the group, in key order.
    pub fn buckets(&self) -> impl Iterator<Item = u64> + '_ {
        self.data.all().iter().map(|b| b.id)
    }

    /// Whether `bucket` is to be frozen: `storage.fold_bytes` or `storage.fold_age` reached, or
    /// the group at half its memory cap and no bucket larger. Never an empty one, nor one that
    /// lacks a skipped record: its fold would lose it for good.
    pub(crate) fn fold_due(&self, bucket: u64) -> bool {
        let Some(b) = self.data.bucket(bucket) else {
            return false;
        };
        let active = b.parts.active();
        if b.parked.is_some() || active.versions() == 0 {
            return false;
        }
        let sizes = || self.data.all().iter().map(|b| b.parts.active().bytes());
        let full = sizes().sum::<usize>() > self.settings.memtable_max_bytes / 2;
        active.bytes() >= self.settings.fold_bytes
            || self.now.since(b.since) >= self.settings.fold_age
            || (full && sizes().max() == Some(active.bytes()))
    }

    /// The bytes of memory that a fold of `bucket` would free now: none if none is due or unfinished.
    pub(crate) fn fold_frees(&self, bucket: u64) -> usize {
        self.data.bucket(bucket).map_or(0, |b| {
            let frozen = b.parts.bytes() - b.parts.active().bytes();
            let active = self.fold_due(bucket).then(|| b.parts.active().bytes());
            frozen + active.unwrap_or(0)
        })
    }

    /// The bucket that `id` would commit to, by its first write: a transaction is of one database.
    pub fn bucket_written(&self, id: TxnId) -> Option<u64> {
        if !self.is_active(id) {
            return None;
        }
        let key = self.txns.get(&id)?.writes.first_key()?;
        Some(self.data.of(key).id)
    }

    /// Whether the leader has work on `bucket`'s files: a fold due or unfinished, or what an
    /// earlier leader left. An idle bucket has none.
    pub(crate) fn wants_folder(&self, bucket: u64) -> bool {
        self.data.bucket(bucket).is_some_and(|b| {
            let folded = b.ledger.folded();
            b.whole().iter().any(|f| f.index() > folded)
                || b.parked.is_none() && b.ledger.claims().next().is_some()
                || self.fold_due(bucket)
        })
    }

    /// A timestamp above every one issued or applied.
    pub(crate) fn tick(&mut self) -> Timestamp {
        self.hlc.now(&Now(self.now))
    }

    /// What a folder of `bucket` is told; none if the bucket is not the group's.
    pub(crate) fn fold_work(&mut self, bucket: u64) -> Option<Work> {
        let now = self.tick();
        let b = self.data.bucket(bucket)?;
        // A compaction may count on every commit up to its horizon being in the files.
        let folded = b.files().map_or(0, |f| f.manifest().freeze_index);
        let coming = self.doubt_from().into_iter();
        let coming = coming.chain(b.parts.oldest_after(folded));
        let oldest = self.oldest_view().into_iter();
        let oldest = oldest.chain(coming.map(Timestamp::prev));
        // One it skipped may be a prepare, of any timestamp.
        let skipped = b.parked.map(|_| Timestamp::ZERO);
        let oldest = oldest.chain(self.kept_from()).chain(skipped).min();
        let through = b.files().map_or(0, |f| f.manifest().folded_through);
        let horizon = oldest.unwrap_or(Timestamp::MAX);
        let horizon = horizon.min(Timestamp::from_u64(through));
        let log_from = self.data.log_from.unwrap_or(0);
        let b = self.data.bucket_mut(bucket)?;
        b.horizon = b.horizon.max(horizon);
        // Nor does it hear of a claim it cannot tell to be over: settled, it is folded by nobody.
        let first = b.parked.map_or(u64::MAX, |(first, _)| first);
        let claims = b.ledger.claims().take_while(|c| c.index < first);
        Some(Work {
            frozen: b.whole().to_vec(),
            claims: claims.cloned().collect(),
            folded: b.ledger.folded(),
            known: b.ledger.known(log_from),
            oldest,
            now,
        })
    }

    /// The first log index `bucket` needs once its files hold the freeze at `freeze_index`:
    /// [`Installed::needs`].
    pub(crate) fn needs_after(&self, bucket: u64, freeze_index: u64) -> u64 {
        let b = self.data.bucket(bucket);
        let own = b.and_then(|b| b.ledger.needs_after(freeze_index));
        let own = own.into_iter().chain(b.and_then(|b| b.skipped_from()));
        let ours = |k: &[u8]| self.data.of(k).id == bucket;
        let open = self.in_doubt().filter(|(_, p)| {
            let reads = p.serial.as_ref().and_then(|s| s.reads.first_key());
            p.writes.iter().any(|(k, _)| ours(k))
                || p.locks.iter().any(|(k, _)| ours(k))
                || reads.is_some_and(ours)
        });
        let open = open.map(|(index, _)| index);
        own.chain(open).min().unwrap_or(u64::MAX)
    }

    /// The newest commit timestamp a snapshot from now on is above.
    pub(crate) fn floor(&self) -> Timestamp {
        self.hlc.last()
    }

    /// The first log index some bucket or transaction in doubt still needs, or the newest install record's if lower: it
    /// carries the clock's floor. Zero before the first one.
    pub(crate) fn log_needed_from(&self) -> u64 {
        let all = self.data.all().iter();
        let holds = all.flat_map(|b| b.ledger.holds().into_iter().chain(b.skipped_from()));
        let holds = holds.chain(self.doubt_holds());
        holds.chain([self.data.installed_at]).min().unwrap_or(0)
    }
}

#[cfg(test)]
mod skipped;
#[cfg(test)]
pub(super) mod tests;
