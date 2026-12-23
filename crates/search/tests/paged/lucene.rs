//! Segments that lucene-rust wrote, searched by pages.

use lucene_codecs::field_infos::{
    DocValuesSkipIndexType, DocValuesType, FieldInfo, IndexOptions, VectorEncoding,
    VectorSimilarityFunction,
};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
use lucene_index::index_writer::IndexWriter;
use lucene_mvcc::{Change, Document, Schema, Snapshot, VersionedIndex};
use lucene_search::knn_search::KnnTarget;
use lucene_search::{BooleanQuery, Clause, PhraseQuery, TermQuery};
use lucene_store::ByteBuffersDirectory;

use super::*;

const ROWS: u64 = 5_000;
const DIMS: usize = 128;

struct Random(u64);

impl Random {
    fn below(&mut self, most: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % most
    }

    /// Fifty of a thousand words, some of which are far more common.
    fn words(&mut self) -> Vec<String> {
        let mut word = || {
            let r = self.below(1000);
            format!("w{}", r * r * r / 10_000)
        };
        (0..50).map(|_| word()).collect()
    }

    fn vector(&mut self) -> Vec<f32> {
        let mut one = || self.below(2000) as f32 / 1000.0 - 1.0;
        (0..DIMS).map(|_| one()).collect()
    }

    fn row(&mut self, n: u64) -> Document {
        let row = Document::default().with_text(0, &self.words());
        let row = row.with_number(2, (n * 7919 % 100_003) as i64);
        row.with_vector("vec", self.vector())
    }
}

fn schema() -> Schema {
    let text = FieldInfo::new("body", 0);
    let vector = FieldInfo::new("vec", 1);
    let number = FieldInfo::new("n", 2);
    Schema::new(vec![
        text.with_index_options(IndexOptions::DocsAndFreqsAndPositions),
        vector.with_vectors(
            DIMS as i32,
            VectorEncoding::Float32,
            VectorSimilarityFunction::Euclidean,
        ),
        number.with_doc_values(DocValuesType::Numeric, DocValuesSkipIndexType::None, -1),
    ])
    .unwrap()
}

fn clusters(w: &mut IndexWriter) -> lucene_index::index_writer::Result<()> {
    w.set_knn_vectors_format_for_field("vec", KnnVectorsFormat::ivf(64, 0).unwrap());
    Ok(())
}

/// A segment of `ROWS` rows.
fn segment(random: &mut Random) -> (ByteBuffersDirectory, Files) {
    let index = VersionedIndex::new(schema()).unwrap();
    for ts in 0..ROWS / 1000 {
        let mut upsert = |n: u64| Change::upsert(n.to_be_bytes().to_vec(), random.row(n));
        let changes = (ts * 1000..ts * 1000 + 1000).map(&mut upsert).collect();
        index.apply(ts + 1, changes).unwrap();
    }
    let dir = ByteBuffersDirectory::new();
    index.seal_with(&dir, 0, clusters).unwrap().unwrap();
    let mut names = dir.list_all().unwrap();
    names.sort();
    let file = |name: String| (name.clone(), dir.open(&name).unwrap().to_vec());
    let files = names.into_iter().map(file).collect();
    (dir, files)
}

/// What some searches find, exactly.
fn found(of: &Snapshot) -> Vec<String> {
    let term = |w: &str| Clause::Term(TermQuery::new("body", w.as_bytes().to_vec()));
    let phrase = PhraseQuery::new("body", vec![b"w0".to_vec(), b"w1".to_vec()]);
    let any = [
        vec![term("w500")],
        vec![term("w500"), term("w3008")],
        vec![Clause::Phrase(phrase)],
    ];
    let mut all: Vec<_> = any
        .into_iter()
        .map(|should| {
            let mut query = BooleanQuery::new();
            query.should = should;
            format!("{:?}", of.search(&query, 10).unwrap())
        })
        .collect();
    let near = KnnTarget::Float(Random(77).vector());
    let near = of.knn("vec", &near, 10, 50, 0, None).unwrap();
    all.push(format!("{near:?}"));
    all
}

#[test]
fn a_search_reads_pages_and_nothing_else_does() {
    let r = rig();
    let mut random = Random(9);
    let (whole, files) = segment(&mut random);
    let at = r.put(0, &[(1, &files)]);
    let region = at[0].region;
    // The ends of five files, which share pages, weigh nothing in a long segment.
    let (head, len) = (region.head() * PAGE, region.len + region.paged);
    assert!((head - 6 * PAGE) as u64 * 25 <= len, "{head} of {len}");

    let pages = r.pages(1, 20);
    let dirs = r.open(&pages, &at).unwrap();
    assert_eq!(r.gets(), 1);
    let open = |dir: &dyn Directory| VersionedIndex::open(schema(), &[dir]).unwrap();
    let (paged, whole) = (open(&dirs[0]), open(&whole));
    // Every fifth row changes, and what changed is sealed.
    let last = ROWS / 1000 + 1;
    let changed: Vec<_> = (0..ROWS / 5).map(|n| (n * 5, random.row(n))).collect();
    for index in [&paged, &whole] {
        let upsert = |(n, row): &(u64, Document)| Change::upsert(n.to_be_bytes(), row.clone());
        index
            .apply(last, changed.iter().map(upsert).collect())
            .unwrap();
        let sealed = ByteBuffersDirectory::new();
        index.seal_with(&sealed, 0, clusters).unwrap().unwrap();
    }
    let snapshots = [last - 1, last].map(|at| [&paged, &whole].map(|of| of.snapshot(at).unwrap()));
    assert_eq!((r.gets(), pages.usage().fetched), (1, 0));

    for [paged, whole] in &snapshots {
        let watch = pages.watch(&dirs).unwrap();
        assert_eq!(found(paged), found(whole));
        watch.check().unwrap();
    }
    let usage = pages.usage();
    assert!(usage.pages <= 20 && usage.evicted > 0, "{usage:?}");
}
