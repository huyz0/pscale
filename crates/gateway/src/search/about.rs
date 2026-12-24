//! What a manifest says of one search index: all that it takes to read the index's rows.

use std::error::Error;
use std::sync::Arc;

use pscale_catalog::key;
use pscale_exec::row::Place;
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::{Field, TypeKind};
use pscale_search::service::Read;
use pscale_search::vectors::{Change, Similarity, change, definition};
use pscale_search::{Meaning, Meanings};
use pscale_sql::search::{Metric, SearchIndex};
use pscale_store::KeyRange;

/// The first byte: how the rest is laid out. The metric, the dimensions in two bytes, the table in four
/// and the way to the column follow. The method and its parameters are not there, since no index is
/// other for them.
const VECTORS: u8 = 1;

/// The rows of `table` of the database `db`.
pub(crate) fn rows_of(db: u64, table: u32) -> KeyRange {
    let of = |index| {
        let mut key = Vec::with_capacity(key::PREFIX);
        key::begin(&mut key, db, table, index);
        key
    };
    KeyRange {
        start: of(0),
        end: Some(of(1)),
    }
}

/// What there is to say of `index` of a table with the id `table` and these `columns`; none if it is over no vectors of one length, which
/// `CREATE INDEX` refuses.
pub(super) fn write(table: u32, columns: &[Field], index: &SearchIndex) -> Option<Arc<[u8]>> {
    let (metric, similarity) = match index.metric {
        Metric::L2 => (0, Similarity::Euclidean),
        Metric::InnerProduct => (1, Similarity::InnerProduct),
        Metric::Cosine => (2, Similarity::Angle),
    };
    let of = Vectors::of(columns, *index.columns.first()?, similarity)?;
    let mut out = vec![VECTORS, metric];
    out.extend_from_slice(&of.dims.to_le_bytes());
    out.extend_from_slice(&table.to_le_bytes());
    out.extend_from_slice(of.place.bytes());
    Some(out.into())
}

/// Reads what manifests say of the search indexes that SQL defines.
#[derive(Clone, Copy, Debug, Default)]
pub struct Definitions;

impl Meanings for Definitions {
    fn of(&self, (db, _): (u64, u64), about: &[u8]) -> Option<Meaning> {
        let (&[VECTORS, metric, d0, d1, t0, t1, t2, t3], place) = about.split_first_chunk()? else {
            return None;
        };
        let similarity = match metric {
            0 => Similarity::Euclidean,
            1 => Similarity::InnerProduct,
            2 => Similarity::Angle,
            _ => return None,
        };
        let vectors = Vectors {
            dims: u16::from_le_bytes([d0, d1]),
            similarity,
            place: Place::of_bytes(place),
        };
        let definition = definition(vectors.dims, similarity).ok()?;
        let read: Arc<Read> =
            Arc::new(move |key: &[u8], row: Option<&[u8]>| vectors.read(key, row));
        Some(Meaning {
            definition,
            range: rows_of(db, u32::from_le_bytes([t0, t1, t2, t3])),
            read,
        })
    }
}

/// The vectors of one column, as an index over them has them.
pub(crate) struct Vectors {
    pub(crate) dims: u16,
    pub(crate) similarity: Similarity,
    /// Where they are in a row.
    place: Place,
}

impl Vectors {
    /// Those of the column `at` of `columns`; none if it does not say how long they are.
    pub(crate) fn of(columns: &[Field], at: usize, similarity: Similarity) -> Option<Self> {
        let ty = columns.get(at)?.ty;
        let dims = u16::try_from(ty.typmod).ok()?;
        (ty.kind == TypeKind::Vector && dims > 0).then(|| Vectors {
            dims,
            similarity,
            place: Place::after(columns[..at].iter().map(|c| c.ty.kind)),
        })
    }

    /// `vector` as the index is asked for it; none if it has no neighbours there.
    pub(crate) fn target(&self, vector: Vector<'_>) -> Option<Vec<f32>> {
        let alike = vector.dims() == usize::from(self.dims);
        alike.then(|| indexed(vector, self.similarity))?
    }

    /// What the row under `key`, or that there is none, is to the index.
    pub(crate) fn read(
        &self,
        key: &[u8],
        row: Option<&[u8]>,
    ) -> Result<Change, Box<dyn Error + Send + Sync>> {
        let vector = match row {
            Some(row) => self.place.find(row)?,
            None => None,
        };
        let Some(vector) = vector else {
            return Ok(change(key, None));
        };
        let vector = Vector::checked(vector).filter(|v| v.dims() == usize::from(self.dims));
        let vector = vector.ok_or("a vector of another length")?;
        Ok(change(key, indexed(vector, self.similarity)))
    }
}

/// `vector` as the index has it and is asked for it, if it can: one without a direction, or too
/// long to have a length, has no angle to others.
fn indexed(vector: Vector<'_>, similarity: Similarity) -> Option<Vec<f32>> {
    // ALLOC: one vector, which the index keeps.
    if similarity != Similarity::Angle {
        return Some(vector.elements().collect());
    }
    let norm = vector.norm();
    let unit = |v| (f64::from(v) / norm) as f32;
    (norm > 0.0 && norm.is_finite()).then(|| vector.elements().map(unit).collect())
}

#[cfg(test)]
mod tests;
