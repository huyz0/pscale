//! The index over one column of vectors, for callers that do not know lucene-rust.

use lucene_codecs::field_infos::{FieldInfo, VectorEncoding, VectorSimilarityFunction};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
pub use lucene_mvcc::Change;
use lucene_mvcc::{Document, Schema};
use lucene_search::knn_search::KnnTarget;

use crate::index::{IndexError, Refused, Result};
use crate::{Definition, SearchIndex};

/// The field that the vectors are in.
const FIELD: &str = "vector";
/// How many vectors are together in one cluster, about: what a search reads and scores at once.
const CLUSTER: u32 = 64;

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

/// The keys of the rows with the nearest vectors, the nearest first, among those that `index` has at
/// the commit timestamp `ts` once what `own` gives is laid over them: changes that are not
/// committed, piece by piece until one is empty, each key once in all. None if the index has fewer rows, or
/// so few that they are not to be searched ([`Near::share`]). [`SearchIndex::search`] says when it fails,
/// and where it may be called; it ends with the error of `own`, if that has one.
pub fn nearest(
    index: &SearchIndex,
    ts: u64,
    near: &Near,
    mut own: impl FnMut() -> Result<Vec<Change>>,
) -> Result<Option<Vec<Vec<u8>>>> {
    index.search(ts, |committed| {
        let mut seen = committed.clone();
        loop {
            match own() {
                Ok(piece) if piece.is_empty() => break,
                Ok(piece) => seen = seen.with_own_writes(piece)?,
                Err(e) => return Ok(Err(e)),
            }
        }
        if seen.len() / near.share.max(1) < near.rows {
            return Ok(Ok(None));
        }
        let target = KnnTarget::Float(near.vector.clone());
        // First the clusters that the segments were calibrated for. Where these have too few rows, all.
        for clusters in [0, usize::MAX] {
            let depth = near.depth.max(near.rows);
            let hits = seen.knn(FIELD, &target, near.rows, depth, clusters, None)?;
            if hits.len() == near.rows {
                return Ok(Ok(Some(hits.into_iter().map(|h| h.key).collect())));
            }
        }
        Ok(Ok(None))
    })?
}
