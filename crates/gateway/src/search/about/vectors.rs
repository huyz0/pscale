//! The vectors of a column.

use pscale_exec::plan::TableRef;
use pscale_exec::row::Place;
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::TypeKind;
use pscale_search::Definition;
use pscale_search::vectors::{Change, Similarity, change, definition};
use pscale_sql::search::Metric;

use super::{Unread, place};

/// The first byte: how the rest is laid out. The metric and the dimensions in two bytes follow.
pub(super) const FORM: u8 = 1;

/// The vectors of one column, as an index over them has them.
pub(crate) struct Vectors {
    pub(crate) dims: u16,
    pub(crate) similarity: Similarity,
    /// Where they are in a row.
    place: Place,
}

impl Vectors {
    /// Those of the column `at` of `table`; none if it does not say how long they are.
    pub(crate) fn of(table: &TableRef, at: usize, similarity: Similarity) -> Option<Self> {
        let ty = table.columns.get(at)?.ty;
        let dims = u16::try_from(ty.typmod).ok()?;
        if ty.kind != TypeKind::Vector || dims == 0 {
            return None;
        }
        Some(Vectors {
            dims,
            similarity,
            place: place(table, at)?,
        })
    }

    pub(super) fn of_index(table: &TableRef, at: usize, metric: Metric) -> Option<Self> {
        let similarity = match metric {
            Metric::L2 => Similarity::Euclidean,
            Metric::InnerProduct => Similarity::InnerProduct,
            Metric::Cosine => Similarity::Angle,
        };
        Vectors::of(table, at, similarity)
    }

    /// Those that `kind`, as [`Vectors::kind`] gave it, says are at `place`.
    pub(super) fn of_kind(kind: [u8; 3], place: Place) -> Option<Self> {
        let [metric, d0, d1] = kind;
        let similarity = match metric {
            0 => Similarity::Euclidean,
            1 => Similarity::InnerProduct,
            2 => Similarity::Angle,
            _ => return None,
        };
        Some(Vectors {
            dims: u16::from_le_bytes([d0, d1]),
            similarity,
            place,
        })
    }

    pub(super) fn kind(&self) -> [u8; 3] {
        let metric = match self.similarity {
            Similarity::Euclidean => 0,
            Similarity::InnerProduct => 1,
            Similarity::Angle => 2,
        };
        let [d0, d1] = self.dims.to_le_bytes();
        [metric, d0, d1]
    }

    pub(super) fn place(&self) -> &Place {
        &self.place
    }

    pub(super) fn definition(&self) -> Option<Definition> {
        definition(self.dims, self.similarity).ok()
    }

    /// `vector` as the index is asked for it; none if it has no neighbours there.
    pub(crate) fn target(&self, vector: Vector<'_>) -> Option<Vec<f32>> {
        let alike = vector.dims() == usize::from(self.dims);
        alike.then(|| indexed(vector, self.similarity))?
    }

    /// What the row under `key`, or that there is none, is to the index.
    pub(crate) fn read(&self, key: &[u8], row: Option<&[u8]>) -> Result<Change, Unread> {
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
