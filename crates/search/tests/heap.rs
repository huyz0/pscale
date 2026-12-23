//! What lucene-rust takes of the heap stays within what is reserved for it (AC-13), for text,
//! columns and vectors. The files are in spans, which are not on the heap and hold their own.

#[path = "../src/index/cost.rs"]
#[allow(dead_code)]
mod cost;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lucene_codecs::field_infos::{
    DocValuesSkipIndexType, DocValuesType, FieldInfo, IndexOptions, VectorEncoding,
    VectorSimilarityFunction,
};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
use lucene_index::index_writer::IndexWriter;
use lucene_mvcc::{Change, Document, OpenOptions, Schema, VersionedIndex};
use lucene_store::Directory;
use pscale_blob::{Blob, BlobSettings, MemStore, VirtualTime};
use pscale_cache::{Cache, CacheSettings, NvmeSettings, PageLock, PageSettings};
use pscale_search::{Memory, PackDirectory, Room};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let live = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

// SAFETY: every call goes to `System` unchanged; the counters do not allocate.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` came from `System` by way of `alloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// The heap that `run` takes at most beyond what there was, and what it keeps.
fn peak<T>(run: impl FnOnce() -> T) -> (T, usize, usize) {
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let out = run();
    let most = PEAK.load(Ordering::Relaxed);
    let kept = LIVE.load(Ordering::Relaxed);
    (
        out,
        most.saturating_sub(before),
        kept.saturating_sub(before),
    )
}

fn room() -> Room {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 1);
    let blob = Blob::new(Arc::new(store), Arc::new(time), BlobSettings::default(), 1);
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
            span_bytes: 2 << 30,
            lock: PageLock::AllowUnlocked,
        },
    };
    let cache = Cache::new(blob, None, &settings).unwrap();
    Room::new(&cache, 1, &Memory::new(2 << 30))
}

const DIMENSIONS: usize = 64;

fn schema() -> Schema {
    let body = FieldInfo::new("body", 0).with_index_options(IndexOptions::DocsAndFreqsAndPositions);
    let vector = (VectorEncoding::Float32, VectorSimilarityFunction::Euclidean);
    let column = |name: &str, n, of| {
        FieldInfo::new(name, n).with_doc_values(of, DocValuesSkipIndexType::None, -1)
    };
    let fields = vec![
        body,
        FieldInfo::new("vec", 1).with_vectors(DIMENSIONS as i32, vector.0, vector.1),
        column("n", 2, DocValuesType::Numeric),
        column("city", 3, DocValuesType::Sorted),
        column("raw", 4, DocValuesType::Binary),
    ];
    Schema::new(fields).unwrap()
}

fn random(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x >> 11
}

fn document(shape: &str, x: &mut u64) -> Document {
    let mut text = |words: usize, of: u64| -> Vec<String> {
        (0..words)
            .map(|_| format!("word{}", random(x) % of))
            .collect()
    };
    let doc = Document::default();
    match shape {
        "short text" | "deletes" | "long keys" => doc.with_text(0, &text(5, 1_000)),
        "long text" => doc.with_text(0, &text(200, 5_000)),
        "rare words" => doc.with_text(0, &text(20, u64::MAX)),
        "columns" => {
            let raw = text(4, u64::MAX).concat();
            doc.with_number(2, random(x) as i64)
                .with_bytes(3, format!("city{}", random(x) % 5_000).as_bytes())
                .with_bytes(4, raw.as_bytes())
        }
        _ => doc.with_vector(
            "vec",
            (0..DIMENSIONS).map(|_| random(x) as f32 / 1e16).collect(),
        ),
    }
}

/// What was found to take more than was reserved for it.
struct Checks {
    shape: &'static str,
    docs: usize,
    wrong: Vec<String>,
}

impl Checks {
    #[expect(clippy::print_stdout, reason = "a run tells what it measured")]
    fn within(&mut self, step: &str, took: usize, reserved: usize) {
        let of = format!("{} x{}", self.shape, self.docs);
        let (kib, most) = (took >> 10, reserved >> 10);
        println!("{of:>18} {step:<12} {kib:>8} KiB of {most:>8}");
        if took > reserved {
            self.wrong
                .push(format!("{of}: {step} took {took} of {reserved}"));
        }
    }
}

/// A segment, and what is reserved for it while it is open.
type Written = (PackDirectory, usize);

/// An index, and the heap there was before it.
struct Index {
    inner: VersionedIndex,
    before: usize,
    shape: &'static str,
    docs: usize,
}

impl Index {
    fn new(shape: &'static str, docs: usize) -> Self {
        let before = LIVE.load(Ordering::Relaxed);
        Index {
            inner: VersionedIndex::open_with(schema(), &[], options(shape)).unwrap(),
            before,
            shape,
            docs,
        }
    }

    fn bytes(&self) -> usize {
        self.inner.buffered_bytes() + self.inner.building_bytes()
    }

    /// Writes every row, or deletes it, in commits of 500, then seals.
    fn round(&self, ts: u64, checks: &mut Checks, room: &Room, x: &mut u64) -> Written {
        // What segments there are, which reserve their own.
        let segments = LIVE.load(Ordering::Relaxed).saturating_sub(self.before);
        for chunk in 0..self.docs.div_ceil(500) {
            let keys = chunk * 500..self.docs.min(chunk * 500 + 500);
            let changes = keys.map(|n| {
                let mut key = (n as u64).to_be_bytes().to_vec();
                if let "long keys" | "build" = self.shape {
                    key.resize(100, 7);
                }
                match self.shape {
                    "deletes" | "long keys" if ts > 1 => Change::delete(key),
                    // Of rows from before the index.
                    "build" => Change::delete(key),
                    shape => Change::upsert(key, document(shape, x)),
                }
            });
            let changes: Vec<Change> = changes.collect();
            let reserved = cost::buffers(self.bytes()) + cost::changes(&changes);
            let had = LIVE.load(Ordering::Relaxed).saturating_sub(self.before) - segments;
            let ts = ts * 1_000 + chunk as u64;
            let ((), took, _) = peak(|| self.inner.apply(ts, changes).unwrap());
            if [0, 1, self.docs.div_ceil(500) - 1].contains(&chunk) {
                checks.within("apply", had + took, reserved);
            }
        }
        let dir = PackDirectory::create(room.clone());
        let bytes = self.inner.buffered_bytes();
        let kept = LIVE.load(Ordering::Relaxed).saturating_sub(self.before) - segments;
        checks.within("buffers", kept, cost::buffers(self.bytes()));
        let fields = schema().fields().len();
        let reserved = cost::seal(
            self.inner.buffered(),
            fields,
            bytes,
            self.inner.buffered_ends_bytes(),
        );
        let writer = |w: &mut IndexWriter<'_>| configure(self.shape, w);
        let (stats, took, _) = peak(|| self.inner.seal_with(&dir, 0, writer).unwrap().unwrap());
        checks.within("seal", took, reserved);
        let heap = cost::open(stats.versions + stats.ends, dir.sizes());
        (dir, cost::small(heap))
    }

    fn merge(&self, of: &[&Written], checks: &mut Checks, room: &Room) -> Written {
        let dir = PackDirectory::create(room.clone());
        let sources: Vec<&dyn Directory> = of.iter().map(|(d, _)| d as &dyn Directory).collect();
        let heap = of.iter().map(|(_, heap)| heap).sum();
        let reserved = cost::merge(heap, of.iter().flat_map(|(d, _)| d.sizes()));
        let writer = |w: &mut IndexWriter<'_>| configure(self.shape, w);
        let (stats, took, _) = peak(|| self.inner.merge_with(&sources, &dir, 0, writer).unwrap());
        checks.within("merge", took, reserved);
        let heap = cost::open(stats.versions + stats.ends, dir.sizes());
        (dir, cost::small(heap))
    }
}

fn configure(shape: &str, w: &mut IndexWriter<'_>) -> lucene_index::index_writer::Result<()> {
    if shape == "clusters" {
        w.set_knn_vectors_format_for_field("vec", KnnVectorsFormat::ivf(64, 0).unwrap());
    }
    Ok(())
}

fn options(shape: &str) -> OpenOptions {
    OpenOptions {
        building: shape == "build",
        ..OpenOptions::default()
    }
}

fn open(what: &str, dirs: &[&Written], checks: &mut Checks) {
    let of: Vec<&dyn Directory> = dirs.iter().map(|(d, _)| d as &dyn Directory).collect();
    let options = options(checks.shape);
    let (_open, took, _) = peak(|| VersionedIndex::open_with(schema(), &of, options).unwrap());
    let each = dirs.iter().map(|(_, heap)| heap);
    checks.within(what, took, cost::INDEX + each.sum::<usize>());
}

/// Two seals of `docs` documents each, the second over the first, merges of each and of both, and
/// opens of what there is each time.
fn check(shape: &'static str, docs: usize, room: &Room) -> Vec<String> {
    let mut checks = Checks {
        shape,
        docs,
        wrong: Vec::new(),
    };
    let mut x = 88;
    let index = Index::new(shape, docs);
    let first = index.round(1, &mut checks, room, &mut x);
    open("open one", &[&first], &mut checks);
    let second = index.round(2, &mut checks, room, &mut x);
    open("open two", &[&first, &second], &mut checks);
    // The later one alone keeps the ends of the other's.
    let later = index.merge(&[&second], &mut checks, room);
    open("open later", &[&first, &later], &mut checks);
    let all = index.merge(&[&first, &later], &mut checks, room);
    open("open merged", &[&all], &mut checks);
    checks.wrong
}

/// One test, for the counters are of the whole process.
#[test]
fn what_is_taken_was_reserved() {
    let room = room();
    let most = if cfg!(debug_assertions) {
        3_000
    } else {
        50_000
    };
    let shapes = [
        "short text",
        "long text",
        "rare words",
        "columns",
        "vectors",
        "clusters",
        "deletes",
        "long keys",
        "build",
    ];
    let mut wrong = Vec::new();
    for shape in shapes {
        for docs in [1, 300, most] {
            wrong.extend(check(shape, docs, &room));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
