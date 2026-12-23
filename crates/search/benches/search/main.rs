//! Warm searches of a sealed index in locked memory, and of the same files in lucene-rust's own
//! memory directory (AC-18). With `PSCALE_SEARCH_VS_PG=<directory>`, the rows and queries that
//! `scripts/search-vs-pg.sh` asks Postgres too (AC-19). With `PSCALE_SEARCH_PAGED=1`, segments read a page at a time.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use criterion::criterion_main;
use lucene_codecs::field_infos::{
    FieldInfo, IndexOptions, VectorEncoding, VectorSimilarityFunction,
};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
use lucene_mvcc::{Change, Document, Schema, Snapshot, VersionedIndex};
use lucene_search::knn_search::KnnTarget;
use lucene_search::query::{BooleanQuery, Clause, PhraseQuery, TermQuery};
use lucene_store::byte_buffers_directory::ByteBuffersDirectory;
use lucene_store::{DataOutput, Directory};
use pscale_blob::{Blob, BlobSettings, MemStore, VirtualTime, block_on};
use pscale_cache::{Cache, CacheSettings, PageLock, PageSettings};
use pscale_search::{Memory, PackDirectory, PackRef, PackWriter, Room, open};

#[path = "../../tests/common/mod.rs"]
mod common;
#[cfg(target_os = "linux")]
mod paged;
mod vs_pg;
use common::TestKeys;

const ROWS: u64 = 50_000;
const DIMENSIONS: usize = 64;

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) % n
    }

    /// Fifty words, few of them often.
    fn words(&mut self) -> Vec<String> {
        let mut word = |_| {
            let r = self.next(1_000);
            format!("w{}", r * r * r / 100_000)
        };
        (0..50).map(&mut word).collect()
    }

    fn vector(&mut self, dimensions: usize) -> Vec<f32> {
        let mut at = |_| self.next(2_000) as f32 / 1_000.0 - 1.0;
        (0..dimensions).map(&mut at).collect()
    }
}

fn schema(dimensions: usize) -> Schema {
    let body = FieldInfo::new("body", 0).with_index_options(IndexOptions::DocsAndFreqsAndPositions);
    let vector = (VectorEncoding::Float32, VectorSimilarityFunction::Euclidean);
    let vec = FieldInfo::new("vec", 1).with_vectors(dimensions as i32, vector.0, vector.1);
    Schema::new(vec![body, vec]).unwrap()
}

/// Rows, numbered from `first`, sealed as one segment, with the vectors in clusters of 64 or in a graph.
fn sealed(
    dimensions: usize,
    first: u64,
    rows: impl Iterator<Item = (Vec<String>, Vec<f32>)>,
    graph: bool,
) -> ByteBuffersDirectory {
    let index = VersionedIndex::new(schema(dimensions)).unwrap();
    let mut rows = (first..).zip(rows).peekable();
    for ts in 1.. {
        if rows.peek().is_none() {
            break;
        }
        let row = |(k, (words, vector)): (u64, (Vec<String>, Vec<f32>))| {
            let doc = Document::default().with_text(0, &words);
            Change::upsert(k.to_be_bytes(), doc.with_vector("vec", vector))
        };
        index
            .apply(ts, rows.by_ref().take(1_000).map(row).collect())
            .unwrap();
    }
    let dir = ByteBuffersDirectory::new();
    let clusters = |w: &mut lucene_index::index_writer::IndexWriter<'_>| {
        if !graph {
            w.set_knn_vectors_format_for_field("vec", KnnVectorsFormat::ivf(64, 0).unwrap());
        }
        Ok(())
    };
    index.seal_with(&dir, 0, clusters).unwrap().unwrap();
    dir
}

/// The files of `from`, by way of a pack.
fn packed(from: &ByteBuffersDirectory) -> PackDirectory {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 1);
    let blob = Blob::new(
        Arc::new(store),
        Arc::new(time.clone()),
        BlobSettings::default(),
        1,
    );
    let settings = CacheSettings {
        ram_data_bytes: 1 << 20,
        ram_meta_bytes: 1 << 20,
        pages: PageSettings {
            arena_bytes: 4 << 20,
            overflow_bytes: 0,
            span_bytes: 1 << 30,
            lock: PageLock::AllowUnlocked,
        },
        ..CacheSettings::default()
    };
    let cache = Cache::new(blob, None, &settings).unwrap();
    let room = Room::new(&cache, 1, &Memory::new(1 << 30));
    let dir = PackDirectory::create(room.clone());
    for name in from.list_all().unwrap() {
        let mut out = dir.create_output(&name).unwrap();
        out.write_bytes(&from.open(&name).unwrap());
        out.close().unwrap();
    }
    let keys = TestKeys::new();
    let mut pack = PackWriter::new(PackRef::new(1, 1, 1, 1), &keys, Vec::new());
    let at = dir.seal_into(&mut pack).unwrap();
    let pack = pack.finish().unwrap();
    block_on(&time, async {
        pack.put(cache.blob()).await.unwrap();
        let mut dirs = open::open(&cache, &keys, &room, &[at]).await.unwrap();
        dirs.remove(0)
    })
}

fn term(word: &str) -> Clause {
    Clause::Term(TermQuery::new("body", word.as_bytes().to_vec()))
}

fn any(of: Vec<Clause>) -> BooleanQuery {
    let mut q = BooleanQuery::new();
    q.should = of;
    q
}

type Search = Box<dyn Fn(&Snapshot)>;

fn searches() -> Vec<(&'static str, Search)> {
    let text = |q: BooleanQuery| -> Search {
        Box::new(move |s| {
            black_box(s.search(&q, 10).unwrap());
        })
    };
    let phrase = PhraseQuery::new("body", vec![b"w0".to_vec(), b"w1".to_vec()]);
    let near = KnnTarget::Float(Rng(77).vector(DIMENSIONS));
    vec![
        ("one_term", text(any(vec![term("w498")]))),
        ("two_terms", text(any(vec![term("w498"), term("w2994")]))),
        ("phrase", text(any(vec![Clause::Phrase(phrase)]))),
        (
            "vector",
            Box::new(move |s| {
                black_box(s.knn("vec", &near, 10, 50, 0, None).unwrap());
            }),
        ),
    ]
}

/// The median time of each search over both, taken in turns: one after the other they differ by up
/// to half, by what else the machine does and where the heap lies.
#[expect(clippy::print_stdout, reason = "a bench tells what it measured")]
fn warm() {
    let mut rng = Rng(9);
    let rows = (0..ROWS).map(|_| (rng.words(), rng.vector(DIMENSIONS)));
    let own = sealed(DIMENSIONS, 0, rows, false);
    let spans = packed(&own);
    let of = |dir: &dyn Directory| {
        let index = VersionedIndex::open(schema(DIMENSIONS), &[dir]).unwrap();
        index.snapshot(ROWS).unwrap()
    };
    let both = [of(&own), of(&spans)];
    for (name, search) in searches() {
        let start = Instant::now();
        search(&both[0]);
        let calls = (300_000 / start.elapsed().as_nanos().max(1)).max(1) as u32;
        let mut took = [Vec::new(), Vec::new()];
        for round in 0..600 {
            for which in [round % 2, 1 - round % 2] {
                let start = Instant::now();
                for _ in 0..calls {
                    search(&both[which]);
                }
                took[which].push(start.elapsed() / calls);
            }
        }
        let [own, locked] = took.map(|mut t| {
            t.sort_unstable();
            t[t.len() / 2]
        });
        let ratio = locked.as_secs_f64() / own.as_secs_f64();
        println!("{name:<10} lucene's memory {own:?}, locked {locked:?}: {ratio:.3}");
    }
}

fn benches() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("PSCALE_SEARCH_PAGED").is_some() {
        return paged::run();
    }
    match std::env::var_os("PSCALE_SEARCH_VS_PG") {
        Some(dir) => vs_pg::run(dir.as_ref()),
        None => warm(),
    }
}

criterion_main!(benches);
