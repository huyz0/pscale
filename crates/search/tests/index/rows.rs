//! Rows, the index over them, and what a search is to find in them.

use std::collections::BTreeMap;

use lucene_codecs::field_infos::{
    DocValuesType, FieldInfo, IndexOptions, VectorEncoding, VectorSimilarityFunction,
};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
use lucene_mvcc::{Change, Document, Schema, Snapshot};
use lucene_search::knn_search::KnnTarget;
use lucene_search::query::{BooleanQuery, Clause, PhraseQuery, TermQuery};
use lucene_search::reader::LeafReader;
use pscale_search::Definition;

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) % n
    }

    pub fn one_in(&mut self, n: u64) -> bool {
        self.next(n) == 0
    }
}

/// A row of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub body: Vec<String>,
    pub tag: String,
    pub vector: Option<[f32; 4]>,
    /// Of a world whose rows are so large that a few make a segment that is read by page.
    pub wide: bool,
}

/// What a vector has beside the four numbers that tell it from others.
const WIDE: usize = 4096;

fn vector(of: [f32; 4], wide: bool) -> Vec<f32> {
    let mut vector = of.to_vec();
    if wide {
        vector.resize(WIDE, 0.0);
    }
    vector
}

impl Row {
    pub fn random(rng: &mut Rng) -> Self {
        // Few words, some of them everywhere.
        let word = |rng: &mut Rng| format!("w{}", rng.next(12) * rng.next(12) / 12);
        Row {
            body: (0..=rng.next(8)).map(|_| word(rng)).collect(),
            tag: format!("t{}", rng.next(3)),
            vector: (!rng.one_in(4))
                .then(|| std::array::from_fn(|_| rng.next(1000) as f32 / 100.0)),
            wide: false,
        }
    }

    /// The column of a wide one: bytes that no other row has.
    fn raw(&self) -> Vec<u8> {
        let of = format!("{:?}{:?}", self.body, self.vector);
        let seed = of
            .bytes()
            .fold(7, |n: u64, b| n.wrapping_mul(31) ^ u64::from(b));
        let mut rng = Rng(seed | 1);
        let words = (0..4000).flat_map(|_| rng.next(u64::MAX).to_le_bytes());
        words.collect()
    }

    pub fn document(&self) -> Document {
        let doc = Document::default()
            .with_text(0, &self.body)
            .with_keyword(1, self.tag.as_bytes())
            .with_number(3, self.body.len() as i64);
        let doc = if self.wide {
            doc.with_bytes(4, &self.raw())
        } else {
            doc
        };
        match self.vector {
            Some(v) => doc.with_vector("vec", vector(v, self.wide)),
            None => doc,
        }
    }
}

pub fn key(n: u64) -> Vec<u8> {
    n.to_be_bytes().to_vec()
}

pub fn change((n, row): &(u64, Option<Row>)) -> Change {
    match row {
        Some(row) => Change::upsert(key(*n), row.document()),
        None => Change::delete(key(*n)),
    }
}

pub fn definition() -> Definition {
    define(false)
}

/// The index over the rows of a world, wide ones or not.
pub fn define(wide: bool) -> Definition {
    let none = lucene_codecs::field_infos::DocValuesSkipIndexType::None;
    let numbers = FieldInfo::new("words", 3);
    let numbers = numbers.with_doc_values(DocValuesType::Numeric, none, -1);
    let body = FieldInfo::new("body", 0);
    let tag = FieldInfo::new("tag", 1).with_index_options(IndexOptions::Docs);
    let vector = (VectorEncoding::Float32, VectorSimilarityFunction::Euclidean);
    let dims = if wide { WIDE as i32 } else { 4 };
    let mut fields = vec![
        body.with_index_options(IndexOptions::DocsAndFreqsAndPositions),
        tag.with_omit_norms(true),
        FieldInfo::new("vec", 2).with_vectors(dims, vector.0, vector.1),
        numbers,
    ];
    if !wide {
        return Definition::new(Schema::new(fields).unwrap());
    }
    let raw = FieldInfo::new("raw", 4);
    fields.push(raw.with_doc_values(DocValuesType::Binary, none, -1));
    // A segment with a graph is never read by page.
    Definition::new(Schema::new(fields).unwrap()).with_writer(|w| {
        w.set_knn_vectors_format_for_field("vec", KnnVectorsFormat::ivf(64, 0).unwrap());
        Ok(())
    })
}

/// What a snapshot sees.
pub type Rows = BTreeMap<u64, Row>;

fn term(field: &str, t: &str) -> Clause {
    Clause::Term(TermQuery::new(field, t.as_bytes().to_vec()))
}

fn one(clause: Clause) -> BooleanQuery {
    let mut q = BooleanQuery::new();
    q.must.push(clause);
    q
}

type Asked = (BooleanQuery, Box<dyn Fn(&Row) -> bool>);

fn queries(rng: &mut Rng) -> Vec<Asked> {
    let (a, b) = (format!("w{}", rng.next(8)), format!("w{}", rng.next(8)));
    let tag = format!("t{}", rng.next(3));
    let mut any = BooleanQuery::new();
    any.should.push(term("body", &a));
    any.should.push(term("body", &b));
    let mut both = one(term("body", &a));
    both.must.push(term("tag", &tag));
    let phrase = PhraseQuery::new("body", vec![a.clone().into_bytes(), b.clone().into_bytes()]);
    let (a1, b1, a2, a3) = (a.clone(), b.clone(), a.clone(), a);
    vec![
        (
            any,
            Box::new(move |r| r.body.contains(&a1) || r.body.contains(&b1)),
        ),
        (
            both,
            Box::new(move |r| r.body.contains(&a2) && r.tag == tag),
        ),
        (
            one(Clause::Phrase(phrase)),
            Box::new(move |r| r.body.windows(2).any(|w| w[0] == a3 && w[1] == b)),
        ),
    ]
}

/// Whether `snapshot` gives just `rows`: some texts, how many there are, and the nearest vectors.
pub fn compare(snapshot: &Snapshot, rows: &Rows, wide: bool, rng: &mut Rng) -> Result<(), String> {
    let same = |what: &str, got: Vec<u64>, want: Vec<u64>| {
        let missing: Vec<_> = want.iter().filter(|k| !got.contains(k)).collect();
        let extra: Vec<_> = got.iter().filter(|k| !want.contains(k)).collect();
        if got == want {
            Ok(())
        } else {
            Err(format!(
                "{what}: missing {missing:?}, extra {extra:?}, {} found",
                got.len()
            ))
        }
    };
    let number = |k: &[u8]| u64::from_be_bytes(k.try_into().unwrap());
    if snapshot.len() != rows.len() {
        let mut found = Vec::new();
        for segment in snapshot.columns(&["words"], None).unwrap() {
            let live = segment.live();
            for doc in 0..segment.reader().max_doc {
                if live.is_none_or(|l| l.get(doc as usize)) {
                    found.push(number(&snapshot.key(segment.doc_base() + doc).unwrap()));
                }
            }
        }
        let extra: Vec<_> = found.iter().filter(|k| !rows.contains_key(k)).collect();
        return Err(format!(
            "{} rows, not {}: {found:?} with {extra:?}",
            snapshot.len(),
            rows.len()
        ));
    }
    for (query, matches) in queries(rng) {
        let hits = snapshot.search(&query, 10_000).unwrap();
        let mut got: Vec<u64> = hits.iter().map(|h| number(&h.key)).collect();
        got.sort_unstable();
        let want = rows.iter().filter(|(_, r)| matches(r)).map(|(k, _)| *k);
        same(&format!("{query:?}"), got, want.collect())?;
    }
    let target: [f32; 4] = std::array::from_fn(|_| rng.next(1000) as f32 / 100.0);
    let distance =
        |v: &[f32; 4]| -> f32 { v.iter().zip(&target).map(|(a, b)| (a - b) * (a - b)).sum() };
    let with = rows.values().filter_map(|r| r.vector.as_ref());
    let mut want: Vec<f32> = with.map(distance).collect();
    want.sort_by(f32::total_cmp);
    want.truncate(5);
    let of = KnnTarget::Float(vector(target, wide));
    let hits = snapshot.knn("vec", &of, 5, 10_000, 0, None).unwrap();
    if hits.len() != want.len() {
        return Err(format!("{} nearest, not {}", hits.len(), want.len()));
    }
    for (hit, want) in hits.iter().zip(want) {
        let row = rows.get(&number(&hit.key));
        let near = row.and_then(|r| r.vector.as_ref());
        let exact = distance(near.ok_or("a neighbour that is not there")?);
        let score = 1.0 / (1.0 + exact);
        if (hit.score - score).abs() > 1e-4 || (score - 1.0 / (1.0 + want)).abs() > 1e-4 {
            return Err(format!(
                "a neighbour at {exact}, not {want}, scored {}",
                hit.score
            ));
        }
    }
    if wide {
        return columns(snapshot, rows);
    }
    Ok(())
}

/// Whether each row has its own bytes in the column of wide ones.
fn columns(snapshot: &Snapshot, rows: &Rows) -> Result<(), String> {
    let mut found = 0;
    for segment in snapshot.columns(&["raw"], None).unwrap() {
        let mut raw = segment.reader().binary_doc_values("raw").unwrap();
        for doc in 0..segment.reader().max_doc {
            if segment.live().is_some_and(|l| !l.get(doc as usize)) {
                continue;
            }
            let key = snapshot.key(segment.doc_base() + doc).unwrap();
            let key = u64::from_be_bytes(key.try_into().unwrap());
            let row = rows
                .get(&key)
                .ok_or("a column of a row that is not there")?;
            let there = raw
                .as_mut()
                .is_some_and(|raw| raw.advance_exact(doc).unwrap());
            if !there || raw.as_mut().unwrap().binary_value() != row.raw() {
                return Err(format!("row {key} has another's column"));
            }
            found += 1;
        }
    }
    (found == rows.len())
        .then_some(())
        .ok_or(format!("{found} columns"))
}
