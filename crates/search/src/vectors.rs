//! The index over one column of vectors, for callers that do not know lucene-rust.

use lucene_codecs::field_infos::{FieldInfo, VectorEncoding, VectorSimilarityFunction};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
pub use lucene_mvcc::Change;
use lucene_mvcc::{Document, Schema, Snapshot};
use lucene_search::knn_search::{KnnTarget, Probes};
use lucene_search::query::{BooleanQuery, Clause};

use crate::columns::{self, Beside, Condition, Kind};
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

/// Where a condition leaves so few rows, all of them are given and nobody looks for the nearest.
pub const FEW: usize = 1024;
/// Nor where it leaves more, but too few for a search and not more of all rows than one that finds them may.
const MANY: usize = 32 * FEW;

/// An index of vectors of `dims` dimensions, in clusters, with columns of these kinds beside. Its segments can be read
/// by page.
pub fn definition(dims: u16, similarity: Similarity, beside: &[Kind]) -> Result<Definition> {
    let field = FieldInfo::new(FIELD, 0).with_vectors(
        dims.into(),
        VectorEncoding::Float32,
        similarity.function(),
    );
    let mut fields = vec![field];
    fields.extend(columns::fields(beside, 1));
    let schema = Schema::new(fields)?;
    let clusters =
        KnnVectorsFormat::ivf(CLUSTER, 0).map_err(|_| IndexError::from(Refused::Invalid))?;
    Ok(Definition::new(schema).with_writer(move |w| {
        w.set_knn_vectors_format_for_field(FIELD, clusters);
        Ok(())
    }))
}

/// What becomes of the row with the key `key`: it has this vector now, or none that the index is to know, and these
/// values in the columns beside. One that is gone is [`Change::delete`].
pub fn change(key: &[u8], vector: Option<Vec<f32>>, (kinds, values): Beside<'_>) -> Change {
    if vector.is_none() && kinds.is_empty() {
        return Change::delete(key);
    }
    let mut doc = Document::default();
    if let Some(v) = vector {
        doc = doc.with_vector(FIELD, v);
    }
    Change::upsert(key, columns::add(doc, 1, kinds, values))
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
    /// What the rows must have in the columns beside. Of one that lacks a long value here the row must tell.
    pub beside: Vec<Condition>,
}

/// What a search found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Nearest {
    /// The keys of the nearest rows, as many as it was to find, the nearest first.
    First(Vec<Vec<u8>>),
    /// The keys of all rows that the conditions hold for, in no order: also of those without a vector.
    All(Vec<Vec<u8>>),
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
/// there are so few that they are not to be searched ([`Near::share`]). [`SearchIndex::search`] says when it fails,
/// and where it may be called; it ends with the error of `own`, if that has one.
pub fn nearest(
    index: &SearchIndex,
    ts: u64,
    near: &Near,
    mut own: impl FnMut() -> Result<Vec<Change>>,
    hold: impl FnOnce(usize) -> Result<()>,
) -> Result<Option<Nearest>> {
    index.search(ts, |committed| {
        let seen = match laid_over(committed, &mut own)? {
            Ok(seen) => seen,
            Err(e) => return Ok(Err(e)),
        };
        let beside = BooleanQuery {
            filter: columns::filter(&near.beside),
            ..BooleanQuery::default()
        };
        let mut of = seen.len();
        if !near.beside.is_empty() {
            of = columns::count(&seen, beside.clone())?;
            // To read these takes no longer than a scan.
            let is_share = of <= MANY && of <= seen.len() / near.share.max(1);
            if of <= FEW || is_share && of / near.share.max(1) < near.rows {
                if let Err(e) = hold(of) {
                    return Ok(Err(e));
                }
                let mut keys = Vec::with_capacity(of);
                let whole = seen.keys(&beside, of, |key| keys.push(key.to_vec()))?;
                // Two ways to the same rows. Should they ever differ a scan is to find them.
                debug_assert!(whole && keys.len() == of, "{} keys of {of}", keys.len());
                if !whole || keys.len() != of {
                    return Ok(Ok(None));
                }
                return Ok(Ok(Some(Nearest::All(keys))));
            }
        }
        if of / near.share.max(1) < near.rows {
            return Ok(Ok(None));
        }
        let beside = (!near.beside.is_empty()).then(|| Clause::from(beside));
        let target = KnnTarget::Float(near.vector.clone());
        let find = |probes| {
            let depth = near.depth.max(near.rows);
            seen.knn_with(FIELD, &target, near.rows, depth, probes, beside.as_ref())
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
        let keys = || hits.into_iter().map(|h| h.key).collect();
        Ok(Ok(found.then(|| Nearest::First(keys()))))
    })?
}
