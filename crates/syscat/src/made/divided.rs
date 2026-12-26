//! Tables that are divided into partitions, as `pg_partitioned_table` and `pg_inherits` have them.

use pscale_exec::Result;
use pscale_exec::types::Datum::{Bool, Int2, Int4, Null, Oid};
use pscale_exec::types::TypeKind;

use super::relations::To;
use super::{Of, Wanted, char, class, numbers, storage};

/// `pg_am`: hash indexes, whose operator classes the partitions go by.
const HASH: u32 = 405;

pub(super) fn tables(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in wanted.tables(of.catalog) {
        let Some(d) = t.def.divided.as_ref().filter(|_| wanted.has(t.def.id)) else {
            continue;
        };
        let types = || d.columns.iter().map(|c| t.def.columns[*c].ty.oid);
        let columns = d.columns.iter().map(|c| Int2(t.attnum(*c)));
        let classes = types().map(|ty| Oid(class(HASH, ty, None)));
        let collations = types().map(|ty| Oid(storage(ty).collation));
        to(&[
            Oid(t.def.id),
            char(b'h'),
            Int2(d.columns.len() as i16),
            Oid(0),
            numbers(TypeKind::Int2Vector, columns)?,
            numbers(TypeKind::OidVector, classes)?,
            numbers(TypeKind::OidVector, collations)?,
            Null,
        ])?;
    }
    Ok(())
}

/// The partitions, and the indexes of partitions that are parts of an index of the whole table.
pub(super) fn inherits(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in wanted.tables(of.catalog) {
        let Some(part) = &t.part else {
            continue;
        };
        let indexes = part.indexes.iter().map(|(whole, own)| (*own, *whole));
        for (own, whole) in std::iter::once((t.def.id, part.parent)).chain(indexes) {
            if wanted.has(own) {
                to(&[Oid(own), Oid(whole), Int4(1), Bool(false)])?;
            }
        }
    }
    Ok(())
}
