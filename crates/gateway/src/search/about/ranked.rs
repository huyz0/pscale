//! The texts of a column, to be ranked.

use pscale_exec::plan::TableRef;
use pscale_exec::row::Place;
use pscale_exec::scalar::search::{Configuration, config, config_oid};
use pscale_exec::types::TypeKind;
use pscale_search::Definition;
use pscale_search::ranked::{Change, change, definition};
use pscale_sql::types::Oid;

use super::{Included, Unread, place};

/// The first byte: how the rest is laid out. The configuration's number follows in four bytes. A
/// configuration that comes to read texts in another way needs another first byte, so that its
/// indexes are made again.
pub(super) const FORM: u8 = 3;

/// The texts of one column, as an index that ranks them has them.
#[derive(Debug, PartialEq)]
pub(crate) struct Texts {
    config: Configuration,
    /// Where one is in a row.
    place: Place,
}

impl Texts {
    /// Those of the column `at` of `table`, read by the configuration with this number; none if it is of
    /// another type or there is no such configuration.
    pub(crate) fn of(table: &TableRef, at: usize, configuration: Oid) -> Option<Self> {
        let is_text = matches!(
            table.columns.get(at)?.ty.kind,
            TypeKind::Text | TypeKind::Varchar
        );
        let place = place(table, at)?;
        Self::of_kind(configuration.to_le_bytes(), place).filter(|_| is_text)
    }

    /// Those that `kind`, as [`Texts::kind`] gave it, says are at `place`.
    pub(super) fn of_kind(kind: [u8; 4], place: Place) -> Option<Self> {
        let config = config(u32::from_le_bytes(kind).into()).ok()?;
        Some(Texts { config, place })
    }

    pub(super) fn kind(&self) -> [u8; 4] {
        config_oid(self.config).to_le_bytes()
    }

    pub(super) fn place(&self) -> &Place {
        &self.place
    }

    pub(super) fn definition(&self, beside: &Included) -> Option<Definition> {
        definition(beside.kinds()).ok()
    }

    /// What the row under `key`, or that there is none, is to an index with these columns `beside`.
    pub(crate) fn read(
        &self,
        key: &[u8],
        row: Option<&[u8]>,
        beside: &Included,
    ) -> Result<Change, Unread> {
        let Some(row) = row else {
            return Ok(Change::delete(key));
        };
        let text = self.place.find(row)?.map(std::str::from_utf8).transpose()?;
        let values = beside.values(row)?;
        Ok(change(key, self.config, text, (beside.kinds(), &values)))
    }
}
