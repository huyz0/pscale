//! The index over one column of vectors, for callers that do not know lucene-rust.

use lucene_codecs::field_infos::{FieldInfo, VectorEncoding, VectorSimilarityFunction};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
pub use lucene_mvcc::Change;
use lucene_mvcc::{Document, Schema, Snapshot};
use lucene_search::knn_search::{KnnTarget, Probes};

use crate::index::{IndexError, Refused, Result};
use crate::{Definition, SearchIndex};

/// The field that the vectors are in.
const FIELD: &str = "vector";
/// How many vectors are together in one cluster, about: what a search reads and scores at once.
const CLUSTER: u32 = 256;
/// As many as this a search looks at closely in the clusters that a segment was calibrated for.
const CALIBRATED: usize = 40;
/// For each row beyond, clusters are read that hold about so many, at the least.
const SPARE: usize = 8;
/// So a search that looks at this many times as many rows reads so many clusters of each segment, or more.
pub const CLOSELY: usize = CLUSTER as usize / SPARE;

/// What makes one vector nearer than another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Similarity {
    /// A smaller Euclidean distance.
    Euclidean,
    /// A greater inner product.
    InnerProduct,
    /// A smaller angle. The vectors have length 1, in the index and in searches: whoever gives them sees to that.
    Angle,
}

impl Similarity {
    fn function(self) -> VectorSimilarityFunction {
        match self {
            Similarity::Euclidean => VectorSimilarityFunction::Euclidean,
            Similarity::InnerProduct => VectorSimilarityFunction::MaximumInnerProduct,
            Similarity::Angle => VectorSimilarityFunction::DotProduct,
        }
    }
}

/// An index of vectors of `dims` dimensions, in clusters. Its segments can be read by page.
pub fn definition(dims: u16, similarity: Similarity) -> Result<Definition> {
    let field = FieldInfo::new(FIELD, 0).with_vectors(
        dims.into(),
        VectorEncoding::Float32,
        similarity.function(),
    );
    let schema = Schema::new(vec![field])?;
    let clusters =
        KnnVectorsFormat::ivf(CLUSTER, 0).map_err(|_| IndexError::from(Refused::Invalid))?;
    Ok(Definition::new(schema).with_writer(move |w| {
        w.set_knn_vectors_format_for_field(FIELD, clusters);
        Ok(())
    }))
}

/// What becomes of the row with the key `key`: it has this vector now, or none that the index is to know.
pub fn change(key: &[u8], vector: Option<Vec<f32>>) -> Change {
    match vector {
        Some(v) => Change::upsert(key, Document::default().with_vector(FIELD, v)),
        None => Change::delete(key),
    }
}

/// What a search is for.
#[derive(Clone, Debug, PartialEq)]
pub struct Near {
    /// The vector, as [`change`] takes one.
    pub vector: Vec<f32>,
    /// How many rows it is to find.
    pub rows: usize,
    /// How many it is to look at closely, of each segment: `rows` at least.
    pub depth: usize,
    /// It is not to search if it would find more than one row of this many.
    pub share: usize,
}

/// `committed` with what `own` gives laid over it, or the error of `own`.
pub(crate) fn laid_over(
    committed: &Snapshot,
    own: &mut impl FnMut() -> Result<Vec<Change>>,
) -> lucene_mvcc::Result<Result<Snapshot>> {
    let mut seen = committed.clone();
    loop {
        match own() {
            Ok(piece) if piece.is_empty() => return Ok(Ok(seen)),
            Ok(piece) => seen = seen.with_own_writes(piece)?,
            Err(e) => return Ok(Err(e)),
        }
    }
}

/// The keys of the rows with the nearest vectors, the nearest first, among those that `index` has at
/// the commit timestamp `ts` once what `own` gives is laid over them: changes that are not
/// committed, piece by piece until one is empty, each key once in all. None if it does not find as many, or
/// the index has so few that they are not to be searched ([`Near::share`]). [`SearchIndex::search`] says when it fails,
/// and where it may be called; it ends with the error of `own`, if that has one.
pub fn nearest(
    index: &SearchIndex,
    ts: u64,
    near: &Near,
    mut own: impl FnMut() -> Result<Vec<Change>>,
) -> Result<Option<Vec<Vec<u8>>>> {
    index.search(ts, |committed| {
        let seen = match laid_over(committed, &mut own)? {
            Ok(seen) => seen,
            Err(e) => return Ok(Err(e)),
        };
        if seen.len() / near.share.max(1) < near.rows {
            return Ok(Ok(None));
        }
        let target = KnnTarget::Float(near.vector.clone());
        let find = |probes| {
            let depth = near.depth.max(near.rows);
            seen.knn_with(FIELD, &target, near.rows, depth, probes, None)
        };
        // The clusters that a segment was calibrated for hold the nearest few. More rows, and those that lie
        // behind many deleted ones, are looked for in ever more clusters until these bring next to none.
        let few = near.depth.max(near.rows) <= CALIBRATED;
        let mut hits = if few { find(Probes::Auto)? } else { Vec::new() };
        if hits.len() < near.rows {
            hits = find(Probes::Growing {
                least: near.depth.max(near.rows) / CLOSELY,
                most: usize::MAX,
                hits: near.depth.max(near.rows),
            })?;
        }
        let found = hits.len() == near.rows;
        Ok(Ok(found.then(|| hits.into_iter().map(|h| h.key).collect())))
    })?
}
