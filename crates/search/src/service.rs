//! [`Service`]: the search indexes of a node's buckets (decision OQ-78).
//!
//! Which indexes a bucket has, and what each is, its manifest says, in an [`IndexSet`]: folds, seals
//! and searches go by that alone (decision OQ-82). A [`Handover`] is a wish to change it. The service
//! creates, builds, rebuilds, merges and drops, in turns that the bucket's folder gives it
//! ([`Indexes::job`]); and it seals what each fold needs ([`Indexes::seal`]).
//!
//! An index is open where somebody searches it: [`Service::reader`] opens it from the set, and a tap on the
//! rows' memory has what was committed since. Whoever uses it next applies what is in the tap, so
//! commits wait for nothing. A fold opens a closed one for as long as it seals it.

mod build;
mod handed;
mod job;
mod open;
mod part;
mod seal;
mod task;

use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bytes::Bytes;
use lucene_mvcc::Change as RowChange;
use pscale_bucket::Search;
use pscale_cache::Cache;
use pscale_crypto::MacKey;
use pscale_fold::indexes::{Change, Set};
use pscale_fold::{Indexes, Rows};
use pscale_sst::{KeyRange, Keyring};

use crate::index::{Result, lock};
use crate::set::IndexKey;
use crate::{Definition, Files, IndexSet, Limits, Memory, Pages, Room, SearchIndex, Tasks};

use job::Folded;
use part::Part;

/// What a row is to an index: the change of the key that the index knows it by, which deletes it if
/// the row is gone, or none of the index's.
pub type Read = dyn Fn(&[u8], Option<&[u8]>) -> std::result::Result<RowChange, Box<dyn StdError + Send + Sync>>
    + Send
    + Sync;

/// What an index is.
#[derive(Clone)]
pub struct Meaning {
    /// What it indexes.
    pub definition: Definition,
    /// The keys of the rows it is over.
    pub range: KeyRange,
    /// Reads a row.
    pub read: Arc<Read>,
}

/// Reads what sets and handovers say about indexes.
pub trait Meanings: Send + Sync {
    /// What the index `key` is, about which they say `about`. None if this node cannot read that: then
    /// it leaves the index as it is, which falls behind.
    fn of(&self, key: IndexKey, about: &[u8]) -> Option<Meaning>;
}

/// Whether whoever waits for an index wants no answer any more. Asked after each piece of work.
pub type Stop<'a> = &'a (dyn Fn() -> bool + Sync);

/// The definitions of a database as one version of its catalog has them: a wish that its bucket's set
/// have just these of it. The round of upkeep that leads in its term takes it, and forgets it once the
/// set is so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handover {
    /// The term that whoever read the catalog led in: of an older one, it says nothing about what another
    /// leader did since.
    pub term: u64,
    /// The catalog's version: of two in a term the higher counts.
    pub version: u64,
    /// What [`Meanings`] reads of each index in the bucket, by its id.
    pub indexes: BTreeMap<u64, Arc<[u8]>>,
}

/// How far an index is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Searches use it.
    Ready,
    /// It lacks commits.
    Behind,
    /// It is being built, or will be.
    Building,
    /// The bucket's set has no room for it.
    Full,
    /// The last try to build it failed; there will be another.
    Failed,
}

/// How a node's indexes work.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// The memory of one database's indexes.
    pub memory: usize,
    /// Of that, for what searches read by page. Without it every segment is read whole.
    pub pages: Option<Limits>,
    /// Segments above this many bytes are read by page.
    pub whole_max: u64,
    /// The bytes of commits that may wait for one index before it is closed instead.
    pub tap: usize,
    /// The bytes of rows that an index takes between two looks whether to stop.
    pub piece: usize,
    /// How long an index that nobody searches stays open.
    pub idle: Duration,
    /// The bytes of rows that a build buffers before it writes a segment.
    pub build: usize,
    /// How many segments of about the same size are merged into one.
    pub fanout: usize,
    /// The largest segment a merge makes, in bytes.
    pub largest: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            memory: 1 << 30,
            pages: Some(Limits {
                bytes: 256 << 20,
                wait: Duration::from_secs(30),
                retry: Duration::from_secs(1),
            }),
            whole_max: 4 << 20,
            tap: 64 << 20,
            piece: 1 << 20,
            idle: Duration::from_secs(300),
            build: 256 << 20,
            fanout: 4,
            largest: 512 << 20,
        }
    }
}

/// What every bucket of the node uses.
struct Node {
    cache: Cache,
    keys: Arc<dyn Keyring>,
    mac: Arc<MacKey>,
    tasks: Arc<dyn Tasks>,
    meanings: Arc<dyn Meanings>,
    settings: Settings,
    /// The databases that have an index open.
    databases: Mutex<BTreeMap<u64, Weak<Files>>>,
}

impl Node {
    /// Where the files of `db`'s indexes go. All of them share it, as long as one is open.
    fn files(&self, db: u64) -> Result<Arc<Files>> {
        let mut databases = lock(&self.databases);
        // One whose key was revoked stays so, also when a new one is there.
        let open = databases.get(&db).and_then(Weak::upgrade);
        if let Some(files) = open.filter(|f| f.check().is_ok()) {
            return Ok(files);
        }
        let memory = Memory::new(self.settings.memory);
        let room = Room::new(&self.cache, db, &memory);
        let pages = self.settings.pages;
        let pages =
            pages.map(|limits| Pages::new(&self.cache, &room, Arc::clone(&self.tasks), limits));
        let files = match pages.transpose()?.flatten() {
            Some(pages) => Files::from(&pages),
            None => Files::from(&room),
        };
        let files = Arc::new(files);
        databases.retain(|_, f| f.strong_count() > 0);
        databases.insert(db, Arc::downgrade(&files));
        Ok(files)
    }

    fn decode(&self, bucket: u64, search: &Search) -> pscale_sst::Result<IndexSet> {
        IndexSet::decode(bucket, &search.set, &self.mac)
    }
}

/// An edit of a bucket's set, for its folder.
struct Edit<F> {
    node: Arc<Node>,
    bucket: u64,
    edit: F,
}

impl<F> Edit<F>
where
    F: Fn(&mut IndexSet, u64) -> pscale_sst::Result<()> + Send + Sync + 'static,
{
    /// For the bucket of `part`. `edit` gets the set and the freeze of the newest fold.
    fn of(part: &Part, edit: F) -> Arc<dyn Change> {
        Arc::new(Edit {
            node: Arc::clone(&part.node),
            bucket: part.bucket,
            edit,
        })
    }
}

impl<F> Change for Edit<F>
where
    F: Fn(&mut IndexSet, u64) -> pscale_sst::Result<()> + Send + Sync,
{
    fn apply(&self, now: Option<&Search>, freeze_index: u64) -> Option<Set> {
        let mut set = match now {
            Some(search) => self.node.decode(self.bucket, search).ok()?,
            None => IndexSet::new(self.bucket, freeze_index),
        };
        (self.edit)(&mut set, freeze_index).ok()?;
        let packs = set.packs().into_iter().map(|p| p.id).collect();
        let bytes = Bytes::from(set.encode(&self.node.mac).ok()?);
        Some(Set { bytes, packs })
    }
}

/// See the module documentation. Clones share everything.
#[derive(Clone)]
pub struct Service {
    node: Arc<Node>,
    parts: Arc<Mutex<Parts>>,
}

/// The buckets whose indexes somebody asked for.
#[derive(Default)]
struct Parts {
    of: BTreeMap<u64, Arc<Part>>,
    /// With so many, those that nobody uses are let go of.
    most: usize,
}

impl Parts {
    fn trim(&mut self) {
        if self.of.len() >= self.most {
            self.of
                .retain(|_, p| Arc::strong_count(p) > 1 || p.count_open() > 0);
            // So each costs a look or two, however many there are.
            self.most = (2 * self.of.len()).max(64);
        }
    }
}

impl Service {
    /// The indexes of the buckets whose files are read through `cache`. `mac` is the cell's integrity
    /// key; `tasks` fetches pages.
    pub fn new(
        cache: Cache,
        keys: Arc<dyn Keyring>,
        mac: Arc<MacKey>,
        tasks: Arc<dyn Tasks>,
        meanings: Arc<dyn Meanings>,
        settings: Settings,
    ) -> Self {
        let node = Node {
            cache,
            keys,
            mac,
            tasks,
            meanings,
            settings,
            databases: Mutex::default(),
        };
        Service {
            node: Arc::new(node),
            parts: Arc::default(),
        }
    }

    fn part(&self, bucket: u64) -> Arc<Part> {
        let mut parts = lock(&self.parts);
        if let Some(part) = parts.of.get(&bucket) {
            return Arc::clone(part);
        }
        parts.trim();
        let part = Arc::new(Part::new(Arc::clone(&self.node), bucket));
        parts.of.insert(bucket, Arc::clone(&part));
        part
    }

    /// Those of `bucket`, for its folder ([`pscale_fold::Shared::indexes`]).
    pub fn indexes(&self, bucket: u64) -> Arc<dyn Indexes> {
        Arc::new(Folded(self.part(bucket)))
    }

    /// Wishes that the set of `bucket` have the indexes of database `db` that `handover` says.
    pub fn hand_over(&self, bucket: u64, db: u64, handover: Handover) {
        self.part(bucket).hand_over(db, handover);
    }

    /// How far the index `key` is in the bucket with the key `at`, which is `bucket`.
    pub async fn status(
        &self,
        rows: &dyn Rows,
        (bucket, at): (u64, &[u8]),
        key: IndexKey,
    ) -> Result<Status> {
        self.part(bucket).status(rows, at, key).await
    }

    /// The bytes of the files that the index `key` has in the bucket with the key `at`, which is `bucket`.
    pub async fn size(
        &self,
        rows: &dyn Rows,
        (bucket, at): (u64, &[u8]),
        key: IndexKey,
    ) -> Result<u64> {
        self.part(bucket).size(rows, at, key).await
    }

    /// The index `key` over rows in `bucket`, which has the key `at`, open and with every commit that `rows` had when this was
    /// called. A search at a snapshot below which all is applied
    /// ([`Txn::read_index`](../../pscale_store/struct.Txn.html#method.read_index) waits for that, and comes
    /// first) finds what the snapshot sees. Refused if the index cannot serve now: the rows are to be
    /// scanned instead.
    ///
    /// The first call after a while reads files and applies what memory holds, which can take a core
    /// for seconds: it ends with [`IndexError::Stopped`](crate::IndexError::Stopped) soon after `stop` says so, and the next goes on
    /// from there.
    pub async fn reader(
        &self,
        rows: &dyn Rows,
        (bucket, at): (u64, &[u8]),
        key: IndexKey,
        stop: Stop<'_>,
    ) -> Result<Arc<SearchIndex>> {
        self.part(bucket).reader(rows, at, key, stop).await
    }

    /// Whether the index `key` over rows in `bucket` is open, so that [`Service::reader`] only has it take
    /// the commits since. Unknown while somebody opens it, or has it take them.
    pub fn is_live(&self, bucket: u64, key: IndexKey) -> Option<bool> {
        self.part(bucket).is_live(key)
    }

    /// How many indexes are open.
    pub fn open(&self) -> usize {
        lock(&self.parts).of.values().map(|p| p.count_open()).sum()
    }
}

#[cfg(test)]
mod tests {
    use pscale_blob::{Blob, BlobSettings, MemStore, VirtualTime};
    use pscale_cache::{CacheSettings, NvmeSettings, PageLock, PageSettings};
    use pscale_sst::crypt::Cipher;

    use super::*;

    fn cache() -> Cache {
        let time = Arc::new(VirtualTime::new());
        let store = Arc::new(MemStore::new(time.clone(), 1));
        let settings = CacheSettings {
            ram_data_bytes: 1 << 16,
            ram_meta_bytes: 1 << 16,
            ram_shards: 1,
            nvme: NvmeSettings {
                region_bytes: 1 << 20,
                flush_bytes: 1 << 16,
            },
            warm_share: 0.5,
            pages: PageSettings {
                arena_bytes: 1 << 18,
                overflow_bytes: 0,
                span_bytes: 1 << 20,
                lock: PageLock::AllowUnlocked,
            },
        };
        Cache::new(
            Blob::new(store, time, BlobSettings::default(), 1),
            None,
            &settings,
        )
        .unwrap()
    }

    struct Nothing;

    impl Tasks for Nothing {
        fn run(&self, _: futures_util::future::BoxFuture<'static, ()>) {}
    }

    impl Keyring for Nothing {
        fn current_version(&self, _: u64) -> pscale_sst::Result<u32> {
            unreachable!("nothing is read")
        }
        fn sst_cipher(&self, _: u64, _: u32, _: u128) -> pscale_sst::Result<Arc<dyn Cipher>> {
            unreachable!("nothing is read")
        }
        fn range_cipher(&self, _: u64, _: u32) -> pscale_sst::Result<Arc<dyn Cipher>> {
            unreachable!("nothing is read")
        }
        fn directory_mac(&self, _: u128, _: &[u8]) -> pscale_sst::Result<[u8; 16]> {
            unreachable!("nothing is read")
        }
    }

    impl Meanings for Nothing {
        fn of(&self, _: IndexKey, _: &[u8]) -> Option<Meaning> {
            None
        }
    }

    /// A node leads many buckets one after another: those it left take no memory.
    #[test]
    fn buckets_that_nobody_uses_are_forgotten() {
        let mac = Arc::new(MacKey::from_slice(&[1; 32]));
        let keys = Arc::new(Nothing);
        let (tasks, none) = (Arc::new(Nothing), Arc::new(Nothing));
        let service = Service::new(cache(), keys, mac, tasks, none, Settings::default());
        let used: Vec<_> = (0..100).map(|b| service.indexes(b)).collect();
        for bucket in 100..10_000 {
            drop(service.indexes(bucket));
            assert!(lock(&service.parts).of.len() <= 256);
        }
        let parts = lock(&service.parts);
        assert!((0..100).all(|b| parts.of.contains_key(&b)));
        drop(used);
    }

    /// The indexes of a database share one budget, whatever other databases open and close.
    #[test]
    fn a_database_has_one_budget() {
        let mac = Arc::new(MacKey::from_slice(&[1; 32]));
        let keys = Arc::new(Nothing);
        let (tasks, none) = (Arc::new(Nothing), Arc::new(Nothing));
        let settings = Settings {
            pages: None,
            ..Settings::default()
        };
        let service = Service::new(cache(), keys, mac, tasks, none, settings);
        let first = service.node.files(1).unwrap();
        for db in 2..100 {
            drop(service.node.files(db).unwrap());
            assert!(lock(&service.node.databases).len() <= 2);
            assert!(Arc::ptr_eq(&first, &service.node.files(1).unwrap()));
        }
    }
}
