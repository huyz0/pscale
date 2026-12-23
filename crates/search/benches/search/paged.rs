//! Searches over segments read a page at a time: how much their heads are (AC-31), how many rounds a cold
//! search takes (AC-32), and what a page from NVMe and a warm search cost (AC-41).

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use lucene_mvcc::{Change, Document, Snapshot, VersionedIndex};
use lucene_search::knn_search::KnnTarget;
use lucene_search::query::{Clause, PhraseQuery};
use lucene_store::byte_buffers_directory::ByteBuffersDirectory;
use lucene_store::{DataOutput, Directory};
use pscale_blob::{Blob, BlobSettings, Faults, MemStore, Op, TokioTimer};
use pscale_cache::{Cache, CacheSettings, MemDevice, NvmeSettings, PageLock, PageSettings};
use pscale_search::open::{keep, open, open_paged};
use pscale_search::pack::{Pack, Placed};
use pscale_search::{Limits, Memory, PackDirectory, PackRef, PackWriter, Pages, Room, Tasks};
use tokio::runtime::{Builder, Handle, Runtime};

use super::{Rng, any, schema, sealed, term};
use crate::common::TestKeys;

const SEGMENTS: u64 = 10;
const ROWS: u64 = 50_000;
const DIMENSIONS: usize = 128;
const NAME: PackRef = PackRef { bucket: 1, id: 1 };
/// Much longer than anything else a search does, so that its time tells the rounds.
const LATENCY: Duration = Duration::from_millis(400);

/// What the vectors lie around, as embeddings of like things are near each other.
fn centres() -> Vec<Vec<f32>> {
    let mut rng = Rng(8);
    (0..1_000).map(|_| rng.vector(DIMENSIONS)).collect()
}

struct OnRuntime(Handle);

impl Tasks for OnRuntime {
    fn run(&self, task: BoxFuture<'static, ()>) {
        self.0.spawn(task);
    }
}

struct Rig {
    runtime: Runtime,
    store: MemStore,
    keys: TestKeys,
    placed: Vec<Placed>,
    pack: Pack,
}

type Search = Box<dyn Fn(&Snapshot) -> String>;

fn searches() -> Vec<(&'static str, Search)> {
    let text = |of: Vec<Clause>| -> Search {
        let query = any(of);
        Box::new(move |s| format!("{:?}", s.search(&query, 10).unwrap()))
    };
    let phrase = PhraseQuery::new("body", vec![b"w0".to_vec(), b"w1".to_vec()]);
    let mut filtered = any(vec![term("w498")]);
    filtered.must.push(term("w10"));
    let near = Arc::new(KnnTarget::Float(Rng(77).near(&centres())));
    let vector = Arc::clone(&near);
    vec![
        ("one term", text(vec![term("w498")])),
        ("two terms", text(vec![term("w498"), term("w2994")])),
        ("phrase", text(vec![Clause::Phrase(phrase)])),
        (
            "vector",
            Box::new(move |s| format!("{:?}", s.knn("vec", &vector, 10, 50, 0, None).unwrap())),
        ),
        (
            "term with a filter",
            Box::new(move |s| format!("{:?}", s.search(&filtered, 10).unwrap())),
        ),
        (
            "vector with a filter",
            Box::new(move |s| {
                let filter = term("w10");
                format!(
                    "{:?}",
                    s.knn("vec", &near, 10, 50, 0, Some(&filter)).unwrap()
                )
            }),
        ),
    ]
}

impl Rig {
    /// Segments of rows that no other has, in one pack in the store.
    fn new() -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap();
        let entered = runtime.enter();
        let store = MemStore::new(Arc::new(TokioTimer::new()), 3);
        let keys = TestKeys::new();
        let mut rng = Rng(9);
        let centres = centres();
        let mut placed = Vec::new();
        let mut pack = PackWriter::new(NAME, &keys, Vec::new()).with_whole_max(0);
        let locked = cache(&store, false);
        let room = Room::new(&locked, 1, &Memory::new(4 << 30));
        for n in 0..SEGMENTS {
            let rows = (0..ROWS).map(|_| (rng.words(), rng.near(&centres)));
            let own = sealed(DIMENSIONS, n * ROWS, rows, false);
            placed.push(into(&room, &own).seal_into(&mut pack).unwrap());
        }
        let pack = pack.finish().unwrap();
        runtime.block_on(pack.put(locked.blob())).unwrap();
        drop(entered);
        Rig {
            runtime,
            store,
            keys,
            placed,
            pack,
        }
    }

    fn cache(&self, nvme: bool) -> Cache {
        let _entered = self.runtime.enter();
        cache(&self.store, nvme)
    }

    fn pages(&self, room: &Room, cache: &Cache) -> Pages {
        let limits = Limits {
            bytes: 1 << 30,
            wait: Duration::from_secs(60),
            retry: Duration::ZERO,
        };
        let tasks = Arc::new(OnRuntime(self.runtime.handle().clone()));
        let pages = Pages::new(cache, room, tasks, limits).unwrap();
        pages.expect("a kernel with userfaultfd")
    }
}

fn into(room: &Room, own: &ByteBuffersDirectory) -> PackDirectory {
    let dir = PackDirectory::create(room.clone());
    for name in own.list_all().unwrap() {
        let mut out = dir.create_output(&name).unwrap();
        out.write_bytes(&own.open(&name).unwrap());
        out.close().unwrap();
    }
    dir
}

fn cache(store: &MemStore, nvme: bool) -> Cache {
    let time = Arc::new(TokioTimer::new());
    let settings = BlobSettings::default();
    let blob = Blob::new(Arc::new(store.clone()), time, settings, 9);
    let settings = CacheSettings {
        ram_data_bytes: 1 << 20,
        ram_meta_bytes: 1 << 20,
        nvme: NvmeSettings {
            region_bytes: 64 << 20,
            flush_bytes: 1 << 20,
        },
        pages: PageSettings {
            arena_bytes: 4 << 20,
            overflow_bytes: 0,
            span_bytes: 4 << 30,
            lock: PageLock::AllowUnlocked,
        },
        ..CacheSettings::default()
    };
    let device = nvme.then(|| Arc::new(MemDevice::new(2 << 30)) as _);
    Cache::new(blob, device, &settings).unwrap()
}

/// The index over `dirs`, with rows in its buffer too.
fn snapshot(dirs: &[PackDirectory]) -> Snapshot {
    let dirs: Vec<&dyn Directory> = dirs.iter().map(|d| d as &dyn Directory).collect();
    let index = VersionedIndex::open(schema(DIMENSIONS), &dirs).unwrap();
    let (mut rng, centres) = (Rng(10), centres());
    let row = |k: u64| {
        let doc = Document::default().with_text(0, &rng.words());
        Change::upsert(k.to_be_bytes(), doc.with_vector("vec", rng.near(&centres)))
    };
    let ts = ROWS;
    index.apply(ts, (0..500).map(row).collect()).unwrap();
    index.snapshot(ts).unwrap()
}

#[expect(clippy::print_stdout, reason = "a bench tells what it measured")]
pub fn run() {
    let r = Rig::new();
    let (mut heads, mut all) = (0, 0);
    for at in &r.placed {
        heads += at.region.len;
        all += at.region.len + at.region.paged;
    }
    let share = heads as f64 * 100.0 / all as f64;
    println!("heads {heads} of {all} bytes: {share:.2}%");

    // Cold: each search has a cache that has nothing.
    let mut right = Vec::new();
    for (name, search) in searches() {
        let cache = r.cache(false);
        let room = Room::new(&cache, 1, &Memory::new(4 << 30));
        let pages = r.pages(&room, &cache);
        let before = r.store.served(Op::Get);
        let opened = open_paged(&cache, &r.keys, &pages, &r.placed);
        let dirs = r.runtime.block_on(opened).unwrap();
        let opened = r.store.served(Op::Get);
        let index = snapshot(&dirs);
        r.store.set_faults(Faults {
            latency: LATENCY,
            ..Faults::NONE
        });
        let start = Instant::now();
        let watch = pages.watch(&dirs).unwrap();
        right.push(search(&index));
        watch.check().unwrap();
        let took = start.elapsed();
        r.store.set_faults(Faults::NONE);
        let usage = pages.usage();
        println!(
            "cold {name}: {:.2} rounds of {LATENCY:?}, {} GETs after {} to open, {} pages of which {} faulted",
            took.as_secs_f64() / LATENCY.as_secs_f64(),
            r.store.served(Op::Get) - opened,
            opened - before,
            usage.fetched,
            usage.faulted,
        );
    }

    let cache = r.cache(true);
    keep(&cache, &r.pack, &r.placed);
    let room = Room::new(&cache, 1, &Memory::new(8 << 30));
    let pages = r.pages(&room, &cache);
    let paged = open_paged(&cache, &r.keys, &pages, &r.placed);
    let paged = r.runtime.block_on(paged).unwrap();
    let whole = open(&cache, &r.keys, &room, &r.placed);
    let whole = r.runtime.block_on(whole).unwrap();
    let both = [snapshot(&whole), snapshot(&paged)];
    let search_paged = |search: &Search| {
        let watch = pages.watch(&paged).unwrap();
        let found = search(&both[1]);
        watch.check().unwrap();
        found
    };
    for ((name, search), right) in searches().iter().zip(&right) {
        let gets = r.store.served(Op::Get);
        let fetched = pages.usage().fetched;
        let start = Instant::now();
        assert_eq!(&search_paged(search), right);
        let first = start.elapsed();
        assert_eq!(&search(&both[0]), right);
        assert_eq!(r.store.served(Op::Get), gets);
        let fetched = pages.usage().fetched - fetched;
        let mut took = [Vec::new(), Vec::new()];
        for round in 0..200 {
            for which in [round % 2, 1 - round % 2] {
                let start = Instant::now();
                for _ in 0..5 {
                    if which == 0 {
                        search(&both[0]);
                    } else {
                        search_paged(search);
                    }
                }
                took[which].push(start.elapsed() / 5);
            }
        }
        let [whole, paged] = took.map(|mut t| {
            t.sort_unstable();
            t[t.len() / 2]
        });
        println!(
            "warm {name}: whole {whole:?}, paged {paged:?}: {:.3}; first {first:?}, {fetched} pages from NVMe that no search before it needed",
            paged.as_secs_f64() / whole.as_secs_f64(),
        );
    }

    // One fault at a time, on a thread that waits for it.
    let pages = r.pages(&room, &cache);
    let dirs = open_paged(&cache, &r.keys, &pages, &r.placed);
    let dirs = r.runtime.block_on(dirs).unwrap();
    let name = dirs[0].list_all().unwrap();
    let largest = name.iter().max_by_key(|n| dirs[0].open(n).unwrap().len());
    let file = dirs[0].open(largest.unwrap()).unwrap();
    let mut took: Vec<Duration> = Vec::new();
    for at in (1 << 20..file.len())
        .step_by(3 * pscale_pager::PAGE)
        .take(200)
    {
        let start = Instant::now();
        std::hint::black_box(file[at]);
        took.push(start.elapsed());
    }
    took.sort_unstable();
    assert_eq!(pages.usage().faulted, took.len() as u64);
    println!(
        "a fault served from NVMe in RAM: median {:?}",
        took[took.len() / 2]
    );
}
