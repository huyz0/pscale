//! The index over one column of vectors, for callers that do not know lucene-rust.

use lucene_codecs::field_infos::{FieldInfo, VectorEncoding, VectorSimilarityFunction};
use lucene_codecs::per_field_knn_vectors::KnnVectorsFormat;
use lucene_mvcc::{Change, Document, Schema};

use crate::Definition;
use crate::index::{IndexError, Refused, Result};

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
