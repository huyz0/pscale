//! Sequences, which are relations with one row and columns that are the same for all.

use pscale_catalog::Snapshot;
use pscale_exec::Result;
use pscale_exec::types::Datum::{Bool, Int8, Oid};
use pscale_sql::SequenceDef;

use super::relations::To;
use super::{Of, Wanted};

/// Their columns: name and type.
pub(crate) const COLUMNS: [(&str, u32); 3] =
    [("last_value", 20), ("log_cnt", 20), ("is_called", 16)];

/// Those of `catalog` whose numbers are `wanted`.
pub(super) fn wanted<'a>(
    catalog: &'a Snapshot,
    wanted: &'a Wanted,
) -> impl Iterator<Item = &'a SequenceDef> {
    let (all, these) = match wanted {
        Wanted::All => (Some(catalog.sequences()), &[][..]),
        Wanted::These(these) => (None, &these[..]),
    };
    let these = these.iter().filter_map(|&id| catalog.sequence_by_id(id));
    all.into_iter().flatten().chain(these).map(|s| &**s)
}

pub(super) fn sequences(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for s in self::wanted(of.catalog, wanted) {
        let p = &s.params;
        to(&[
            Oid(s.id),
            Oid(p.ty),
            Int8(p.start),
            Int8(p.increment),
            Int8(p.max),
            Int8(p.min),
            Int8(p.cache),
            Bool(p.cycle),
        ])?;
    }
    Ok(())
}
