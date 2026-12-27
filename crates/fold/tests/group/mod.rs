//! A group in miniature: one shared log, nodes that apply it, leaders that maintain one bucket's
//! files over one object store, and a gate that stops a leader between any two requests.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Poll;
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::{Either, poll_fn, select};
use pscale_blob::{
    Attempt, Blob, BlobError, BlobSettings, BudgetSettings, ByteRange, ClassLimits, Got, Head,
    ListPage, MemStore, ObjectKey, Op, PutCondition, Timer, Transport, Version, VirtualTime,
    block_on,
};
use pscale_bucket::store::{ObjectManifests, sst_key};
use pscale_bucket::{Fence, Fold, Manifest, Manifests, Parts, View, Written};
use pscale_cache::{Cache, CacheSettings, PageLock, PageSettings};
use pscale_clock::Timestamp;
use pscale_crypto::{Key, MacKey};
use pscale_fold::compact::{Options, Policy};
use pscale_fold::{
    Files, FoldError, Folder, Held, Host, Installed, Ledger, Record, Round, Settings, Shared,
    Storage, Tenure, Work, flush::flush, maintain,
};
use pscale_sst::zone::NoZones;
use pscale_sst::{Keyring, WriterOptions};

mod gate;
mod node;
pub mod stand;
use gate::*;
pub use node::Node;
use node::*;
use stand::Wishes;

pub mod testkit {
    use pscale_sst as sst;
    include!("../../../sst/src/testkit.rs");
}
use testkit::TestKeys;

pub const BUCKET: u64 = 7;
pub const NODES: usize = 3;

/// `(key, ts, value)`; no value is a delete.
pub type Row = (Vec<u8>, u64, Option<Vec<u8>>);

pub fn key(db: u64, k: u32) -> Vec<u8> {
    let mut v = db.to_be_bytes().to_vec();
    v.extend_from_slice(&[0; 8]);
    v.extend_from_slice(&k.to_be_bytes());
    v
}

pub const HOUR: Duration = Duration::from_secs(3600);

pub type Rows = Vec<(Vec<u8>, Option<Vec<u8>>)>;

/// `n` rows from key `from` over three databases, one in five a delete.
pub fn rows(from: u32, n: u32) -> Rows {
    (from..from + n)
        .map(|i| {
            let v = (i % 5 != 4).then(|| vec![i as u8; 40]);
            (key(u64::from(i % 3) + 2, i % 40), v)
        })
        .collect()
}

pub fn ts(t: u64) -> Timestamp {
    Timestamp::from_u64(t)
}

#[derive(Clone, Debug)]
enum Entry {
    Start,
    Rows(Vec<Row>),
    Record(Record),
}

#[derive(Default)]
struct Log {
    /// Entry `i` has index `i + 1`.
    entries: Vec<(u64, Entry)>,
    term: u64,
    /// The first index a node that restarts finds.
    first: u64,
}

/// How a run up to the gate ended.
pub enum Ran {
    Done(Result<Round, FoldError>),
    Stopped,
}

pub type Job<'a> = Pin<Box<dyn Future<Output = Result<Round, FoldError>> + 'a>>;

pub struct Group {
    pub time: Arc<VirtualTime>,
    pub store: MemStore,
    pub keys: Arc<TestKeys>,
    pub nodes: Vec<Node>,
    pub settings: Settings,
    log: Arc<Mutex<Log>>,
    pub history: RefCell<Vec<Row>>,
    pub(crate) wishes: Arc<Mutex<Wishes>>,
    next_ts: Cell<u64>,
}

/// Small files, small blocks, and a compaction at every second L0 file.
pub fn eager() -> Settings {
    let small = WriterOptions {
        block_size: 256,
        index_partition: 256,
        filter_keys: 16,
        ..WriterOptions::default()
    };
    Settings {
        compact: Options {
            writer: WriterOptions {
                codec: pscale_sst::codec::Codec::Zstd,
                ..small.clone()
            },
            target_bytes: 1 << 10,
            max_bytes: 2 << 10,
            ..Options::default()
        },
        flush: small,
        policy: Policy {
            l0_ratio_pct: 0,
            l0_files_max: 20,
            l0_merge_files: 2,
            l0_alike_pct: 300,
        },
        ..Settings::default()
    }
}

impl Group {
    pub fn new(settings: Settings) -> Self {
        let time = Arc::new(VirtualTime::new());
        let store = MemStore::new(time.clone(), 1);
        let keys = Arc::new(TestKeys::new());
        let log = Arc::new(Mutex::new(Log {
            first: 1,
            ..Log::default()
        }));
        let nodes = (0..NODES)
            .map(|id| Self::node(id, &time, &store, &keys, &log, &settings))
            .collect();
        Group {
            time,
            store,
            keys,
            nodes,
            settings,
            log,
            history: RefCell::default(),
            wishes: Arc::default(),
            next_ts: Cell::new(0),
        }
    }

    fn node(
        id: usize,
        time: &Arc<VirtualTime>,
        store: &MemStore,
        keys: &Arc<TestKeys>,
        log: &Arc<Mutex<Log>>,
        settings: &Settings,
    ) -> Node {
        let gate = Arc::new(Gate {
            inner: store.clone(),
            left: AtomicI64::new(-1),
            after: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            open: AtomicBool::new(false),
            failing: AtomicI64::new(0),
            no_packs: AtomicBool::new(false),
        });
        let c = ClassLimits {
            peak_per_s: 1e9,
            sustained_per_s: 1e9,
        };
        let unlimited = BlobSettings {
            budget: BudgetSettings {
                put: c,
                get: c,
                ..BudgetSettings::default()
            },
            hedge: None,
            ..BlobSettings::default()
        };
        let blob = Blob::new(
            Arc::new(Gated(gate.clone())),
            time.clone(),
            unlimited,
            id as u64,
        );
        let small = CacheSettings {
            ram_bytes: 1 << 20,
            ram_shards: 1,
            pages: PageSettings {
                arena_bytes: 2 << 20,
                overflow_bytes: 16 << 20,
                span_bytes: 0,
                lock: PageLock::AllowUnlocked,
            },
            ..CacheSettings::default()
        };
        let cache = Cache::new(blob.clone(), None, &small).unwrap();
        Node {
            id,
            log: log.clone(),
            state: Mutex::default(),
            held: Arc::default(),
            gate,
            storage: Storage {
                blob,
                cache,
                keys: keys.clone(),
            },
            time: time.clone(),
            keys: keys.clone(),
            writer: settings.flush.clone(),
        }
    }

    /// From now on node `n` has its keys by way of `keys`.
    pub fn keyring(&mut self, n: usize, keys: Arc<dyn Keyring>) {
        self.nodes[n].storage.keys = keys;
    }

    pub fn run<F: Future>(&self, f: F) -> F::Output {
        block_on(&self.time, f)
    }

    /// Node `n` leads a new term, once it applied the log and its own first entry.
    pub fn elect(&self, n: usize) {
        let term = {
            let mut log = self.log.lock().unwrap();
            log.term += 1;
            let term = log.term;
            log.entries.push((term, Entry::Start));
            term
        };
        let node = &self.nodes[n];
        node.catch_up();
        let mut s = node.state();
        if let Some(t) = s.tenure.take() {
            t.end();
        }
        s.tenure = Some(Tenure::new(Fence { epoch: 1, term }));
        s.view = None;
        s.snaps.clear();
    }

    /// The leader `n`'s folder, before any request.
    pub fn folder(&self, n: usize) -> Folder<NoZones> {
        self.try_folder(n).expect("the first of its tenure")
    }

    fn manifests(&self, n: usize) -> Manifests {
        let node = &self.nodes[n];
        let nonce = node.state().tenure.clone().expect("elected").fence().term << 32;
        Manifests::new(
            Arc::new(ObjectManifests::new(node.storage.blob.clone())),
            self.keys.clone(),
            MacKey::new(&Key::from_bytes([3; 32])).into(),
            BUCKET,
            n as u64,
            nonce,
        )
    }

    /// Node `n`'s files, for its reads.
    pub fn files(&self, n: usize) -> Files<NoZones> {
        let storage = self.nodes[n].storage.clone();
        let nonce = Arc::new(AtomicI64::new(1 << 40));
        Files::new(
            BUCKET,
            Shared {
                manifests: Arc::new(ObjectManifests::new(storage.blob.clone())),
                storage,
                mac: MacKey::new(&Key::from_bytes([3; 32])).into(),
                node: n as u64,
                settings: self.settings.clone(),
                zones: NoZones,
                random: Arc::new(move || nonce.fetch_add(1, Ordering::Relaxed) as u128),
                indexes: None,
            },
        )
    }

    /// Node `n`'s leadership.
    pub fn tenure(&self, n: usize) -> Tenure {
        self.nodes[n].state().tenure.clone().expect("elected")
    }

    /// Writes the bucket's first manifest, as leader `n`.
    pub fn write(&self, n: usize, m: Manifest) {
        let fence = self.nodes[n].state().tenure.clone().unwrap().fence();
        let done = self.run(self.manifests(n).write(None, m, fence));
        assert!(matches!(done, Ok(Written::Committed(_))), "{done:?}");
    }

    pub fn try_folder(&self, n: usize) -> Result<Folder<NoZones>, FoldError> {
        let node = &self.nodes[n];
        let tenure = node.state().tenure.clone().expect("elected");
        let term = tenure.fence().term;
        Folder::new(
            node.storage.clone(),
            self.manifests(n),
            tenure,
            self.settings.clone(),
            NoZones,
            node.held.clone(),
        )
        .map(|f| {
            f.with_indexes(Arc::new(stand::Stand {
                wishes: self.wishes.clone(),
                term,
                blob: node.storage.blob.clone(),
            }))
        })
    }

    /// Commits `rows` on leader `n`, all in one entry, each at a timestamp of its own.
    pub fn commit(&self, n: usize, rows: &[(Vec<u8>, Option<Vec<u8>>)]) {
        let rows: Vec<Row> = rows
            .iter()
            .map(|(k, v)| {
                self.next_ts.set(self.next_ts.get() + 1);
                (k.clone(), self.next_ts.get(), v.clone())
            })
            .collect();
        self.history.borrow_mut().extend(rows.iter().cloned());
        self.wishes().rows.extend(rows.iter().cloned());
        {
            let mut log = self.log.lock().unwrap();
            let term = log.term;
            log.entries.push((term, Entry::Rows(rows)));
        }
        self.nodes[n].catch_up();
    }

    /// The next commits are of the clock's time, not of the first moments.
    pub fn on_time(&self) {
        let now = Timestamp::from_parts(self.time.now().as_nanos() / 1000, 0);
        self.next_ts.set(self.now().max(now.as_u64()));
    }

    /// The newest commit's timestamp.
    pub fn now(&self) -> u64 {
        self.next_ts.get()
    }

    /// Makes `n`'s memory due to be frozen whenever it holds anything.
    pub fn due(&self, n: usize, due: bool) {
        self.nodes[n].state().due = due;
    }

    /// One round of maintenance.
    pub fn maintain(
        &self,
        n: usize,
        f: &mut Folder<NoZones>,
    ) -> Result<Option<Timestamp>, FoldError> {
        loop {
            let round = self.run(maintain(&self.nodes[n], f))?;
            if !round.more {
                return Ok(round.next);
            }
        }
    }

    /// Logs a freeze of `n`'s memory.
    pub fn freeze(&self, n: usize) {
        let node = &self.nodes[n];
        let (bucket, base) = (BUCKET, node.random());
        let tenure = node.state().tenure.clone().expect("a leader");
        self.run(node.log(&tenure, Record::Freeze { bucket, base }))
            .unwrap();
    }

    /// Runs `job` until it ends or node `n`'s gate stops it.
    pub fn until_stopped(&self, n: usize, job: &mut Job<'_>) -> Ran {
        let gate = &self.nodes[n].gate;
        let stopped = poll_fn(|_| {
            if gate.stopped.load(Ordering::Relaxed) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        match self.run(select(job.as_mut(), stopped)) {
            Either::Left((r, _)) => Ran::Done(r),
            Either::Right(_) => Ran::Stopped,
        }
    }

    /// Node `n` loses its memory and starts over from the log's first entry.
    pub fn restart(&self, n: usize) {
        *self.nodes[n].state() = State {
            applied: self.first() - 1,
            ..State::default()
        };
    }

    /// The first index still in the log.
    pub fn first(&self) -> u64 {
        self.log.lock().unwrap().first
    }

    /// Every install record logged so far.
    pub fn installs(&self) -> Vec<Installed> {
        let log = self.log.lock().unwrap();
        let installs = log.entries.iter().filter_map(|(_, e)| match e {
            Entry::Record(Record::Installed(i)) => Some(i.clone()),
            _ => None,
        });
        installs.collect()
    }

    pub fn served(&self, op: Op) -> u64 {
        self.store.served(op)
    }

    /// Requests of every kind.
    pub fn requests(&self) -> u64 {
        [Op::Get, Op::Head, Op::Put, Op::Delete, Op::List]
            .into_iter()
            .map(|op| self.served(op))
            .sum()
    }

    /// Every SST in the store.
    pub fn objects(&self) -> Vec<ObjectKey> {
        let page = self.run(self.store.list("", None)).unwrap();
        page.keys
            .into_iter()
            .filter(|k| k.as_str().contains("/sst/"))
            .collect()
    }

    /// The files `f`'s manifest names are all in the store.
    pub fn assert_whole(&self, f: &Folder<NoZones>) {
        for e in f.manifest().iter().flat_map(|m| &m.set.ssts) {
            let there = self.store.peek(&sst_key(BUCKET, e.id)).is_some();
            assert!(there, "{:032x} is named and gone", e.id);
        }
        if let Some(m) = f.manifest() {
            self.assert_indexes(m);
        }
    }

    /// Every read of leader `n` at `s` equals the history.
    pub fn assert_reads(&self, n: usize, s: u64) {
        let mut want = BTreeMap::new();
        let mut keys: Vec<Vec<u8>> = Vec::new();
        for (k, t, v) in self.history.borrow().iter() {
            keys.push(k.clone());
            if *t <= s {
                match v {
                    Some(v) => want.insert(k.clone(), v.clone()),
                    None => want.remove(k),
                };
            }
        }
        keys.sort();
        keys.dedup();
        let got = self.run(self.nodes[n].read(&keys, s));
        assert_eq!(got, want, "node {n} at {s}");
    }

    pub fn advance(&self, d: Duration) {
        self.time.advance(d);
    }
}
