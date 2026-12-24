//! The group's committed data: each bucket's memory, the files behind it, and what the log says
//! about both (decision OQ-58).

use std::collections::BTreeMap;
use std::ops::{Bound, ControlFlow};
use std::sync::Arc;

use pscale_bucket::{ApplyError, Entry, Frozen, Parts, VersionRef, View as Files, Write};
use pscale_clock::Timestamp;
use pscale_fold::{Installed, Ledger};
use pscale_sim::SimTime;

/// Which bucket holds which keys: each a contiguous range of databases. Fixed for the life of the
/// engine; moving a bucket between groups is the control plane's work (OQ-2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout(BTreeMap<u64, u64>);

impl Layout {
    /// One bucket for every key.
    pub fn one(bucket: u64) -> Self {
        Self(BTreeMap::from([(0, bucket)]))
    }

    /// Buckets by the lowest database id each holds. The first one also holds every lower id.
    ///
    /// # Panics
    ///
    /// If there is none, or a bucket is named twice.
    pub fn new(first_db: impl IntoIterator<Item = (u64, u64)>) -> Self {
        let l = Self(first_db.into_iter().collect());
        assert!(!l.0.is_empty(), "a group has a bucket");
        let ids: std::collections::BTreeSet<u64> = l.buckets().collect();
        assert_eq!(ids.len(), l.0.len(), "a bucket named twice");
        l
    }

    /// The buckets, in key order.
    pub fn buckets(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.values().copied()
    }
}

impl Default for Layout {
    fn default() -> Self {
        Self::one(1)
    }
}

/// What memory answers: the engine holds only commits since the last folds, so a read it has no
/// version for goes on below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Memory<T> {
    /// The answer.
    Has(T),
    /// The files know: read them outside the engine.
    Below(Base),
}

impl<T> Memory<T> {
    /// Changes the answer.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Memory<U> {
        match self {
            Memory::Has(v) => Memory::Has(f(v)),
            Memory::Below(b) => Memory::Below(b),
        }
    }

    /// The answer, if memory had it.
    pub fn has(self) -> Option<T> {
        match self {
            Memory::Has(v) => Some(v),
            Memory::Below(_) => None,
        }
    }
}

/// Where a read goes on: a bucket's files as of the moment memory was asked.
#[derive(Clone, Debug)]
pub struct Base {
    /// The bucket.
    pub bucket: u64,
    /// Its files; none while this leader does not know the bucket's manifest: load it
    /// ([`Replica::show`](crate::Replica::show)), then ask again.
    pub files: Option<Arc<Files>>,
    /// The timestamp to read them at.
    pub ts: Timestamp,
}

impl PartialEq for Base {
    /// The same files, not equal ones.
    fn eq(&self, other: &Self) -> bool {
        let same = match (&self.files, &other.files) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same && (self.bucket, self.ts) == (other.bucket, other.ts)
    }
}

impl Eq for Base {}

/// What the files said of a key, for an operation that asked ([`Memory::Below`]). It counts only
/// while the bucket's files are the ones it was read from.
#[derive(Clone, Debug)]
pub struct Known {
    /// The files read ([`Base::files`]).
    pub files: Arc<Files>,
    /// Whether the key's newest version in them is live.
    pub live: bool,
}

/// What this node knows of a bucket's files.
#[derive(Clone, Debug)]
enum Below {
    /// Nothing: a new leader has not read the manifest yet.
    Unknown,
    /// The manifest's files; none while it has none, or for data kept in memory only.
    Known(Option<Arc<Files>>),
}

#[derive(Debug)]
pub(super) struct Bucket {
    pub(super) id: u64,
    /// The first key: a database's 8-byte id.
    start: [u8; 8],
    pub(super) parts: Parts,
    below: Below,
    pub(super) ledger: Ledger,
    /// When the active part took its first commit.
    pub(super) since: SimTime,
    /// The first and last log index of a commit or prepare skipped since its database is revoked,
    /// until the files hold what they said: this node lacks data only the log has.
    pub(super) parked: Option<(u64, u64)>,
    /// The newest version memory let go: conflicts with older ones than it are not seen here.
    pub(super) dropped: Timestamp,
    /// Its files were known once.
    met: bool,
    /// The highest horizon a compaction of this leader's may have.
    pub(super) horizon: Timestamp,
}

impl Bucket {
    fn new(id: u64, start: [u8; 8], stored: bool) -> Self {
        Self {
            id,
            start,
            parts: Parts::new(),
            below: if stored {
                Below::Unknown
            } else {
                Below::Known(None)
            },
            ledger: Ledger::new(),
            since: SimTime::ZERO,
            parked: None,
            dropped: Timestamp::ZERO,
            met: false,
            horizon: Timestamp::ZERO,
        }
    }

    /// The frozen parts this node may fold: those without a skipped commit, since a fold that
    /// lacks one loses it for good. An earlier leader that had the key may have frozen one.
    pub(super) fn whole(&self) -> &[Arc<Frozen>] {
        let all = self.parts.frozen();
        let first = self.skipped_from().unwrap_or(u64::MAX);
        &all[..all.partition_point(|f| f.index() < first)]
    }

    /// The first log index of what this node skipped and still lacks.
    pub(super) fn skipped_from(&self) -> Option<u64> {
        self.parked.map(|(first, _)| first)
    }

    /// Where a read at `ts` that found nothing in memory goes on; none if there are no files.
    pub(super) fn base(&self, ts: Timestamp) -> Option<Base> {
        let files = match &self.below {
            Below::Known(None) => return None,
            Below::Known(Some(f)) => Some(Arc::clone(f)),
            Below::Unknown => None,
        };
        Some(Base {
            bucket: self.id,
            files,
            ts,
        })
    }

    /// `v`, or what is below memory without it.
    fn or_below<'a>(
        &self,
        v: Option<VersionRef<'a>>,
        ts: Timestamp,
    ) -> Memory<Option<VersionRef<'a>>> {
        match v {
            Some(v) => Memory::Has(Some(v)),
            None => self.base(ts).map_or(Memory::Has(None), Memory::Below),
        }
    }

    pub(super) fn is_unknown(&self) -> bool {
        matches!(self.below, Below::Unknown)
    }

    /// The oldest snapshot that memory finds every later version for, if it `looks` for them, and
    /// that the files are whole for.
    pub(super) fn whole_from(&self, looks: bool) -> Timestamp {
        let files = self.files().map_or(0, |f| f.manifest().gc_horizon);
        let files = self.horizon.max(Timestamp::from_u64(files));
        if looks {
            files.max(self.dropped)
        } else {
            files
        }
    }

    /// The files known, if any.
    pub(super) fn files(&self) -> Option<&Arc<Files>> {
        match &self.below {
            Below::Known(f) => f.as_ref(),
            Below::Unknown => None,
        }
    }
}

/// Every bucket of the group, in key order.
#[derive(Debug)]
pub(super) struct Data {
    list: Vec<Bucket>,
    /// Bytes in memory, over all.
    bytes: usize,
    /// The data has files: a leader must know them before it reads below memory.
    stored: bool,
    /// Parts the files cover, for the caller to free outside its lock.
    gone: Vec<Arc<Frozen>>,
    /// The log index of the first entry applied: older ones were let go before this node started.
    pub(super) log_from: Option<u64>,
    /// The log index of what is applied now.
    pub(super) log_index: u64,
    /// The log index of the newest install record applied; 0 before the first.
    pub(super) installed_at: u64,
}

impl Data {
    pub(super) fn new(layout: &Layout, stored: bool) -> Self {
        let bucket = |(&first, &id): (&u64, &u64)| Bucket::new(id, first.to_be_bytes(), stored);
        Self {
            list: layout.0.iter().map(bucket).collect(),
            bytes: 0,
            stored,
            gone: Vec::new(),
            log_from: None,
            log_index: 0,
            installed_at: 0,
        }
    }

    /// Forgets all that was applied. Whoever reads a frozen part still may.
    pub(super) fn restart(&mut self) {
        for b in &mut self.list {
            self.gone.extend_from_slice(b.parts.frozen());
            *b = Bucket::new(b.id, b.start, self.stored);
        }
        (self.bytes, self.log_from) = (0, None);
        (self.log_index, self.installed_at) = (0, 0);
    }

    fn index(&self, key: &[u8]) -> usize {
        self.list[1..].partition_point(|b| b.start[..] <= *key)
    }

    /// The bucket `key` belongs to.
    pub(super) fn of(&self, key: &[u8]) -> &Bucket {
        &self.list[self.index(key)]
    }

    pub(super) fn of_mut(&mut self, key: &[u8]) -> &mut Bucket {
        let i = self.index(key);
        &mut self.list[i]
    }

    pub(super) fn all(&self) -> &[Bucket] {
        &self.list
    }

    pub(super) fn all_mut(&mut self) -> &mut [Bucket] {
        &mut self.list
    }

    /// The bucket `id`; none if it is another group's.
    pub(super) fn bucket(&self, id: u64) -> Option<&Bucket> {
        self.list.iter().find(|b| b.id == id)
    }

    pub(super) fn bucket_mut(&mut self, id: u64) -> Option<&mut Bucket> {
        self.list.iter_mut().find(|b| b.id == id)
    }

    /// Bytes in memory.
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether the data has files besides memory.
    pub(super) fn stored(&self) -> bool {
        self.stored
    }

    pub(super) fn apply(
        &mut self,
        key: Box<[u8]>,
        ts: Timestamp,
        value: Option<Box<[u8]>>,
    ) -> Result<(), ApplyError> {
        let index = self.log_index;
        let b = self.of_mut(&key);
        let before = b.parts.bytes();
        b.parts.apply_owned(key, ts, value)?;
        // One transaction may write to several databases, and so to several buckets.
        b.ledger.commit(index);
        let grown = b.parts.bytes() - before;
        self.bytes += grown;
        Ok(())
    }

    /// Applies one commit's writes, in key order and of one bucket.
    pub(super) fn apply_sorted(
        &mut self,
        ts: Timestamp,
        writes: Vec<Write>,
    ) -> Result<(), ApplyError> {
        let Some((first, _)) = writes.first() else {
            return Ok(());
        };
        let index = self.log_index;
        let b = self.of_mut(first);
        let before = b.parts.bytes();
        let done = b.parts.apply_sorted(ts, writes);
        b.ledger.commit(index);
        let grown = b.parts.bytes() - before;
        self.bytes += grown;
        done
    }

    /// The version of `key` visible at `ts`.
    pub(super) fn get(&self, key: &[u8], ts: Timestamp) -> Memory<Option<VersionRef<'_>>> {
        let b = self.of(key);
        b.or_below(b.parts.get(key, ts), ts)
    }

    /// The newest version of `key`.
    pub(super) fn latest(&self, key: &[u8]) -> Memory<Option<VersionRef<'_>>> {
        let b = self.of(key);
        b.or_below(b.parts.latest(key), Timestamp::MAX)
    }

    /// The version of `key` memory holds at `ts`: all there is to see for who looks only for
    /// versions above a snapshot that holds memory ([`super::Engine::oldest_held`]).
    pub(super) fn held(&self, key: &[u8], ts: Timestamp) -> Option<VersionRef<'_>> {
        self.of(key).parts.get(key, ts)
    }

    /// The newest version of `key` in memory, for the same.
    pub(super) fn newest_held(&self, key: &[u8]) -> Option<VersionRef<'_>> {
        self.of(key).parts.latest(key)
    }

    /// The oldest version of `key` above `ts`, a snapshot that holds memory.
    pub(super) fn first_after(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        self.of(key).parts.first_after(key, ts)
    }

    /// The oldest delete of `key` in memory at `ts` or later, for the same.
    pub(super) fn first_delete_from(&self, key: &[u8], ts: Timestamp) -> Option<Timestamp> {
        self.of(key).parts.first_delete_from(key, ts)
    }

    /// The buckets a range meets.
    pub(super) fn over(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> &[Bucket] {
        let first = match start {
            Bound::Included(k) | Bound::Excluded(k) => self.index(k),
            Bound::Unbounded => 0,
        };
        let last = match end {
            Bound::Included(k) => self.index(k),
            Bound::Excluded(k) => self.list[1..].partition_point(|b| b.start[..] < *k),
            Bound::Unbounded => self.list.len() - 1,
        };
        &self.list[first..=last.max(first)]
    }

    /// The buckets of database `db`.
    pub(super) fn of_db(&self, db: u64) -> &[Bucket] {
        let end = db.checked_add(1).map(u64::to_be_bytes);
        let end = end
            .as_ref()
            .map_or(Bound::Unbounded, |e| Bound::Excluded(&e[..]));
        self.over(Bound::Included(&db.to_be_bytes()), end)
    }

    /// Whether a range meets one bucket only.
    pub(super) fn is_one(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.over(start, end).len() == 1
    }

    /// Every key of the range with a version in memory, with the one visible at `ts`.
    pub(super) fn scan_versions<'a>(
        &'a self,
        start: Bound<&'a [u8]>,
        end: Bound<&'a [u8]>,
        ts: Timestamp,
    ) -> impl Iterator<Item = Entry<'a>> + 'a {
        self.over(start, end)
            .iter()
            .flat_map(move |b| b.parts.scan_versions(start, end, ts))
    }

    /// [`Data::scan_versions`], calling `visit` for each until it breaks ([`Merged::visit`]).
    ///
    /// [`Merged::visit`]: pscale_bucket::Merged::visit
    pub(super) fn visit_versions<'a>(
        &'a self,
        start: Bound<&'a [u8]>,
        end: Bound<&'a [u8]>,
        ts: Timestamp,
        mut visit: impl FnMut(&'a [u8], Option<&'a [u8]>, bool) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let mut over = self.over(start, end).iter();
        over.try_for_each(|b| b.parts.scan_versions(start, end, ts).visit(&mut visit))
    }

    /// Where a scan of the range goes on below memory; none if no bucket it meets has files.
    pub(super) fn scan_base(
        &self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        ts: Timestamp,
    ) -> Option<Base> {
        self.over(start, end).iter().find_map(|b| b.base(ts))
    }

    /// Reads of `bucket` go to `files` from now on.
    pub(super) fn show(&mut self, bucket: u64, files: Option<Arc<Files>>) {
        let whole = self.log_from.is_none_or(|first| first <= 1);
        if let Some(b) = self.bucket_mut(bucket) {
            if let Some(f) = files.as_ref().filter(|_| !whole && !b.met) {
                // What the log let go before this node started is in files only.
                let through = Timestamp::from_u64(f.manifest().folded_through);
                b.dropped = b.dropped.max(through);
            }
            b.met = true;
            b.below = Below::Known(files);
        }
    }

    /// Forgets every file set: another leader may have replaced them.
    pub(super) fn forget_files(&mut self) {
        if self.stored {
            for b in &mut self.list {
                b.below = Below::Unknown;
            }
        }
    }

    /// Takes the frozen parts the files cover out of memory, oldest first. A leader's reads go to
    /// the files it knows, so only those count, and a snapshot at or above `held` still looks for
    /// newer versions here; a follower (`held` none) goes by the install records it applied.
    pub(super) fn trim(&mut self, held: Option<Option<Timestamp>>) {
        for b in &mut self.list {
            if b.parts.frozen().is_empty() {
                continue;
            }
            let (through, pinned) = match held {
                Some(pinned) => (b.files().map_or(0, |f| f.manifest().freeze_index), pinned),
                None => (b.ledger.folded(), None),
            };
            let gone = b.parts.take_covered(through, pinned);
            let newest = gone.iter().map(|f| f.table().newest()).max();
            b.dropped = b.dropped.max(newest.unwrap_or_default());
            self.bytes -= gone.iter().map(|f| f.table().bytes()).sum::<usize>();
            self.gone.extend(gone);
        }
    }

    pub(super) fn take_gone(&mut self) -> Vec<Arc<Frozen>> {
        std::mem::take(&mut self.gone)
    }

    pub(super) fn installed(&mut self, i: &Installed, index: u64) {
        self.installed_at = self.installed_at.max(index);
        if let Some(b) = self.bucket_mut(i.bucket) {
            b.ledger.installed(i);
            // What was skipped up to here is in the files, or never comes.
            let done = i.freeze_index.min(i.needs.saturating_sub(1));
            let left = b.parked.filter(|(_, last)| *last > done);
            b.parked = left.map(|(first, last)| (first.max(done + 1), last));
        }
    }
}
