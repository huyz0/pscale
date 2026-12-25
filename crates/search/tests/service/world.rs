//! A store with search indexes over its rows, and what each search is to find.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use lucene_mvcc::Change;
use pscale_blob::{
    Attempt, BlobError, ByteRange, Got, Head, ListPage, MemStore, ObjectKey, PutCondition,
    Transport, Version,
};
use pscale_bucket::{Frozen, Manifest};
use pscale_clock::Timestamp;
use pscale_crypto::MacKey;
use pscale_fold::indexes::{Job, Sealed, Turn};
use pscale_fold::{Indexes, Shared};
use pscale_search::service::{Handover, Meaning, Meanings, Service, Settings};
use pscale_search::{IndexError, IndexSet, Limits, SearchIndex, Status, Tasks};
use pscale_sim::Entropy;
use pscale_sst::KeyRange;
use pscale_sst::zone::NoZones;
use pscale_store::{FileSettings, Keys, Store};
use pscale_txn::Isolation::ReadCommitted;
use tokio::runtime::{Builder, Runtime};

use crate::cell::{Cell, small};
use crate::common::{DB, Seeded, Steps, begin, key};
use crate::rows::{Rng, Row, Rows, change, compare, definition};

pub const BUCKET: u64 = 7;
/// An index of the test's database.
pub const fn index(id: u64) -> (u64, u64) {
    (DB, id)
}

/// The rows of one table.
fn range() -> KeyRange {
    KeyRange {
        start: key("t"),
        end: Some(key("u")),
    }
}

pub fn row_key(n: u64) -> Vec<u8> {
    [key("t"), n.to_be_bytes().to_vec()].concat()
}

/// A row's value is what it is made from.
fn row(value: &[u8]) -> Row {
    Row::random(&mut Rng(u64::from_be_bytes(value.try_into().unwrap()) | 1))
}

/// The rows from here on are none of the indexes'.
pub const OTHERS: u64 = 1 << 32;
/// A value that no index can read.
pub const BAD: &[u8] = b"bad";
/// The version of an index that has no use for those.
pub const LENIENT: u32 = 100;
/// One that no node can read.
pub const UNREAD: u32 = 101;
/// One at which the reader panics.
pub const PANIC: &[u8] = b"panic";

fn read(key: &[u8], value: Option<&[u8]>) -> Result<Change, &'static str> {
    let n = u64::from_be_bytes(key[9..].try_into().unwrap());
    if value == Some(BAD) {
        return Err("a bad value");
    }
    assert!(value != Some(PANIC), "planned");
    let of = value.filter(|_| n < OTHERS);
    Ok(change(&(n, of.map(row))))
}

/// What a definition says is its version.
#[derive(Clone, Default)]
pub struct Versions {
    /// The next row that an index reads cannot be read.
    pub fails: Arc<AtomicBool>,
    /// This clock goes on by two seconds each time an index reads a row.
    pub clock: Arc<Mutex<Option<Steps>>>,
}

/// What is said about an index at `version`.
pub fn about(version: u32) -> Arc<[u8]> {
    version.to_be_bytes().into()
}

impl Meanings for Versions {
    fn of(&self, key: (u64, u64), about: &[u8]) -> Option<Meaning> {
        assert_eq!(key.0, DB);
        let version = u32::from_be_bytes(*about.first_chunk().unwrap());
        let (clock, fails) = (Arc::clone(&self.clock), Arc::clone(&self.fails));
        (version != UNREAD).then(|| Meaning {
            definition: definition(),
            range: range(),
            read: Arc::new(move |key, value| {
                if let Some(clock) = &*clock.lock().unwrap() {
                    clock.jump(Duration::from_secs(2));
                }
                if fails.swap(false, Ordering::Relaxed) {
                    return Err("once".into());
                }
                let bad = value == Some(BAD) && version == LENIENT;
                Ok(read(key, value.filter(|_| !bad))?)
            }),
        })
    }
}

/// Fetches pages on a thread of its own: whoever misses one holds up the test's.
struct Fetches;

impl Tasks for Fetches {
    fn run(&self, task: BoxFuture<'static, ()>) {
        static OTHER: OnceLock<Runtime> = OnceLock::new();
        let new = || {
            Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap()
        };
        OTHER.get_or_init(new).spawn(task);
    }
}

/// The object store, which can be made to refuse the indexes' packs.
struct Gate {
    objects: MemStore,
    refuses: Arc<AtomicBool>,
    /// The next so many reads of packs fail.
    lost: Arc<AtomicU64>,
    /// After so many writes more none ends.
    hangs: Arc<AtomicU64>,
}

impl Transport for Gate {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        let less = |n: u64| n.checked_sub(1);
        let lost = &self.lost;
        if key.as_str().contains("/search/")
            && lost
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, less)
                .is_ok()
        {
            return Box::pin(async { Err(BlobError::NotFound) });
        }
        self.objects.get(key, range)
    }
    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        self.objects.head(key)
    }
    fn put(&self, key: &ObjectKey, body: Bytes, c: PutCondition) -> Attempt<Version> {
        if self.refuses.load(Ordering::Relaxed) && key.as_str().contains("/search/") {
            return Box::pin(async { Err(BlobError::Refused("no packs".into())) });
        }
        if self.hangs.load(Ordering::Relaxed) == 0 {
            return Box::pin(std::future::pending());
        }
        self.hangs.fetch_sub(1, Ordering::Relaxed);
        self.objects.put(key, body, c)
    }
    fn delete(&self, key: &ObjectKey) -> Attempt<()> {
        self.objects.delete(key)
    }
    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage> {
        self.objects.list(prefix, after)
    }
}

pub fn settings() -> Settings {
    Settings {
        memory: 256 << 20,
        pages: None,
        tap: 1 << 20,
        idle: Duration::from_secs(60),
        build: 8 << 10,
        ..Settings::default()
    }
}

/// As above, with large segments read by page, of which few fit.
pub fn paged() -> Settings {
    Settings {
        pages: Some(Limits {
            bytes: 8 * pscale_pager::PAGE,
            wait: Duration::from_secs(30),
            retry: Duration::ZERO,
        }),
        whole_max: 2 << 10,
        ..settings()
    }
}

pub struct World {
    pub cell: Cell,
    pub store: Store,
    pub service: Service,
    pub versions: Versions,
    /// How often it was said which indexes there are to be.
    said: u64,
    pub settings: Settings,
    /// The store takes no packs.
    pub refuses: Arc<AtomicBool>,
    /// The next so many reads of packs fail.
    pub lost: Arc<AtomicU64>,
    /// After so many writes more none ends.
    pub hangs: Arc<AtomicU64>,
    /// A process begun from now on finds no set that it can read.
    pub misread: bool,
    /// How often a bucket was asked for work.
    pub asked: Arc<AtomicU64>,
    pub rows: Rows,
    pub rng: Rng,
}

/// A bucket's indexes, and how often they were asked for work.
struct Asked(Arc<dyn Indexes>, Arc<AtomicU64>);

impl Indexes for Asked {
    fn seal<'a>(
        &'a self,
        now: &'a Manifest,
        part: &'a Arc<Frozen>,
        name: u128,
    ) -> BoxFuture<'a, Sealed> {
        self.0.seal(now, part, name)
    }

    fn job(&self, turn: Turn<'_>) -> Option<Box<dyn Job>> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.job(turn)
    }

    fn rest(&self) {
        self.0.rest();
    }

    fn next(&self) -> Option<Timestamp> {
        self.0.next()
    }
}

/// `misread` as on [`World`].
fn start(
    cell: &mut Cell,
    versions: &Versions,
    settings: Settings,
    (misread, asked): (bool, &Arc<AtomicU64>),
) -> (Store, Service) {
    let mut shared = cell.shared(1);
    let service = serve(&shared, versions, settings, misread);
    let indexes = service.clone();
    let asked = asked.clone();
    shared.indexes = Some(Arc::new(move |bucket| {
        Arc::new(Asked(indexes.indexes(bucket), asked.clone()))
    }));
    let seed = (shared.random)() as u64;
    let files = FileSettings {
        shared,
        layout: cell.layout.clone(),
    };
    let keys = Keys::new(Seeded(Entropy::new(seed)));
    let (disk, clock) = (cell.disk.clone(), cell.clock.clone());
    let store = Store::open_with_files(disk, keys, clock, small(), files).unwrap();
    (store, service)
}

fn serve(
    shared: &Shared<NoZones>,
    versions: &Versions,
    settings: Settings,
    misread: bool,
) -> Service {
    let of = &shared.storage;
    Service::new(
        of.cache.clone(),
        of.keys.clone(),
        match misread {
            true => MacKey::from_slice(&[9; 32]).into(),
            false => shared.mac.clone(),
        },
        Arc::new(Fetches),
        Arc::new(versions.clone()),
        settings,
    )
}

impl World {
    pub fn new(seed: u64) -> Self {
        Self::with(seed, settings())
    }

    pub fn with(seed: u64, settings: Settings) -> Self {
        let mut cell = Cell::default();
        cell.span_bytes = 256 << 20;
        let refuses = Arc::new(AtomicBool::new(false));
        let lost = Arc::new(AtomicU64::new(0));
        let hangs = Arc::new(AtomicU64::new(u64::MAX));
        cell.endpoint = Some(Arc::new(Gate {
            objects: cell.objects.clone(),
            refuses: refuses.clone(),
            lost: lost.clone(),
            hangs: hangs.clone(),
        }));
        let versions = Versions::default();
        let asked = Arc::default();
        let (store, service) = start(&mut cell, &versions, settings, (false, &asked));
        World {
            cell,
            store,
            service,
            versions,
            said: 0,
            settings,
            refuses,
            lost,
            hangs,
            misread: false,
            asked,
            rows: BTreeMap::new(),
            rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        }
    }

    /// From now on searches go through a service that no store holds the buckets of.
    pub fn search_apart(&mut self) {
        let shared = self.cell.shared(1);
        self.service = serve(&shared, &self.versions, self.settings, false);
    }

    /// There are to be just these indexes, each at a version.
    pub fn wants(&mut self, of: &BTreeMap<u64, u32>) {
        self.said += 1;
        let (term, _) = self.store.in_this_term().unwrap();
        self.hand_over(term, self.said, of);
    }

    pub fn hand_over(&self, term: u64, version: u64, of: &BTreeMap<u64, u32>) {
        let indexes = of.iter().map(|(id, v)| (*id, about(*v))).collect();
        self.hand_over_as(term, version, indexes);
    }

    /// What is said about an index at version 1, in so many bytes.
    pub fn long(bytes: usize) -> Arc<[u8]> {
        let mut about = about(1).to_vec();
        about.resize(bytes, 0);
        about.into()
    }

    pub fn hand_over_as(&self, term: u64, version: u64, indexes: BTreeMap<u64, Arc<[u8]>>) {
        let handover = Handover {
            term,
            version,
            indexes,
        };
        self.service.hand_over(BUCKET, DB, handover);
    }

    /// The process ends, and another begins.
    pub fn restart(&mut self) {
        let of = (self.misread, &self.asked);
        (self.store, self.service) = start(&mut self.cell, &self.versions, self.settings, of);
    }

    /// Commits `n` changes of rows below `most` in one transaction, or rolls them back.
    pub async fn write(&mut self, n: u64, most: u64, keep: bool) {
        let txn = begin(&self.store, ReadCommitted);
        let mut rows = self.rows.clone();
        for _ in 0..n {
            let at = self.rng.next(most);
            let seed = (!self.rng.one_in(4)).then(|| self.rng.next(u64::MAX).to_be_bytes());
            txn.write(&row_key(at), seed.as_ref().map(|s| &s[..]))
                .unwrap();
            match seed {
                Some(seed) => rows.insert(at, row(&seed)),
                None => rows.remove(&at),
            };
        }
        // And one that no index is over.
        txn.write(&key("z"), Some(b"other")).unwrap();
        if keep {
            txn.commit().await.unwrap();
            self.rows = rows;
        } else {
            txn.rollback();
        }
    }

    /// Commits one row that the model does not hear of.
    pub async fn put(&self, key: &[u8], value: Option<&[u8]>) {
        let txn = begin(&self.store, ReadCommitted);
        txn.write(key, value).unwrap();
        txn.commit().await.unwrap();
    }

    /// Commits rows that no index is over until they are folded.
    pub async fn fold_others(&self) {
        for _ in 0..20 {
            self.put(&key("z"), Some(&[7; 200])).await;
        }
        self.maintain().await;
    }

    /// Commits rows until they are folded.
    pub async fn fold(&mut self) {
        self.write(60, 200, true).await;
        self.maintain().await;
    }

    /// What the index `id` finds is what the rows are, or why it does not serve.
    pub async fn check(&mut self, id: u64) -> Result<(), IndexError> {
        let txn = begin(&self.store, ReadCommitted);
        let view = txn.view().unwrap();
        txn.read_index(view, &range(), None).await.unwrap();
        let index = self.reader(id).await?;
        let (rows, rng) = (&self.rows, &mut self.rng);
        let found = index.search(view.ts().as_u64(), |s| Ok(compare(s, rows, false, rng)))?;
        found.unwrap_or_else(|e| panic!("wrong answer: {e}"));
        Ok(())
    }

    pub async fn reader(&self, id: u64) -> Result<Arc<SearchIndex>, IndexError> {
        let (at, never) = (key("t"), || false);
        let service = &self.service;
        service
            .reader(&self.store, (BUCKET, &at), index(id), &never)
            .await
    }

    pub async fn status(&self, id: u64) -> Status {
        let at = key("t");
        let status = self.service.status(&self.store, (BUCKET, &at), index(id));
        status.await.unwrap()
    }

    pub async fn maintain(&self) {
        self.store.maintain().await.unwrap();
    }

    /// A round of the store's work while rows are written: every time one waits for the log, the
    /// other goes on.
    pub async fn maintain_and_write(&mut self) {
        let store = self.store.clone();
        let writes = async {
            for _ in 0..6 {
                self.write(5, 200, true).await;
                tokio::task::yield_now().await;
            }
        };
        let (done, ()) = futures_util::join!(store.maintain(), writes);
        done.unwrap();
    }

    /// Goes on until the indexes are as they should be and nothing is to be done.
    pub async fn settle(&self) {
        for _ in 0..4 {
            self.cell.clock.jump(Duration::from_secs(20));
            self.maintain().await;
        }
    }

    /// The bucket's set, as the manifest has it.
    pub async fn set(&self) -> Option<IndexSet> {
        let files = self.store.files_at(&key("t")).await.unwrap()?;
        let search = files.manifest().search.clone()?;
        let mac = MacKey::from_slice(&[3; 32]);
        Some(IndexSet::decode(BUCKET, &search.set, &mac).unwrap())
    }
}
