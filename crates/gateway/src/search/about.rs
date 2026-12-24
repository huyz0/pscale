//! What a manifest says of one search index: all that it takes to read the index's rows.

use std::sync::Arc;

use pscale_catalog::key;
use pscale_exec::row::Place;
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::{Field, TypeKind};
use pscale_search::service::Read;
use pscale_search::vectors::{Similarity, change, definition};
use pscale_search::{Meaning, Meanings};
use pscale_sql::search::{Metric, SearchIndex};
use pscale_store::KeyRange;

/// The first byte: how the rest is laid out. The metric, the dimensions in two bytes, the table in four
/// and the way to the column follow. The method and its parameters are not there, since no index is
/// other for them.
const VECTORS: u8 = 1;

/// The rows of `table` of the database `db`.
pub(super) fn rows_of(db: u64, table: u32) -> KeyRange {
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
    let column = *index.columns.first()?;
    let ty = columns.get(column)?.ty;
    let dims = u16::try_from(ty.typmod).ok()?;
    if ty.kind != TypeKind::Vector || dims == 0 {
        return None;
    }
    let metric = match index.metric {
        Metric::L2 => 0,
        Metric::InnerProduct => 1,
        Metric::Cosine => 2,
    };
    let place = Place::after(columns[..column].iter().map(|c| c.ty.kind));
    let mut out = vec![VECTORS, metric];
    out.extend_from_slice(&dims.to_le_bytes());
    out.extend_from_slice(&table.to_le_bytes());
    out.extend_from_slice(place.bytes());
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
        let dims = u16::from_le_bytes([d0, d1]);
        let place = Place::of_bytes(place);
        let read = move |key: &[u8], row: Option<&[u8]>| {
            let vector = match row {
                Some(row) => place.find(row)?,
                None => None,
            };
            let Some(vector) = vector else {
                return Ok(change(key, None));
            };
            let vector = Vector::checked(vector).filter(|v| v.dims() == usize::from(dims));
            let vector = vector.ok_or("a vector of another length")?;
            Ok(change(key, indexed(vector, similarity)))
        };
        let read: Arc<Read> = Arc::new(read);
        Some(Meaning {
            definition: definition(dims, similarity).ok()?,
            range: rows_of(db, u32::from_le_bytes([t0, t1, t2, t3])),
            read,
        })
    }
}

/// `vector` as the index has it and is asked for it, if it can: one without a direction, or too
/// long to have a length, has no angle to others.
pub(crate) fn indexed(vector: Vector<'_>, similarity: Similarity) -> Option<Vec<f32>> {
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
