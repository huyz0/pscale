//! The defaults of tables' and views' columns.

use std::borrow::Cow;

use pscale_catalog::Snapshot;
use pscale_exec::Result;
use pscale_exec::types::Datum::{Int2, Oid};
use pscale_sql::ColumnDef;

use super::relations::{To, has_default, number};
use super::{Of, Wanted, text, views};
use crate::describe::Tree;

/// The number of the first default: those of a catalog are counted from here.
const DEFAULTS: u32 = 0xC000_0000;

pub(super) fn defaults(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for (oid, d) in default_numbers(of.catalog) {
        if wanted.has(oid) && has_default(&d.column)? {
            let tree = Tree::Default(d.of, d.number).to_string();
            to(&[Oid(oid), Oid(d.of), Int2(d.number), text(&tree)])?;
        }
    }
    Ok(())
}

/// A column that has a default.
pub(super) struct Defaulted<'a> {
    /// The table or the view.
    pub(super) of: u32,
    /// The column's ordinal.
    pub(super) at: usize,
    /// Its number (`attnum`).
    pub(super) number: i16,
    pub(super) column: Cow<'a, ColumnDef>,
}

/// The columns that have defaults, with the defaults' numbers. The catalog gives defaults none: they are
/// counted, which holds within a statement.
pub(super) fn default_numbers(catalog: &Snapshot) -> impl Iterator<Item = (u32, Defaulted<'_>)> {
    let tables = catalog.tables().flat_map(|t| {
        let with = t.attributes().filter(|(_, c)| c.default.is_some());
        with.map(|(at, c)| Defaulted {
            of: t.def.id,
            at,
            number: t.attnum(at),
            column: Cow::Borrowed(c),
        })
    });
    let views = catalog.views().flat_map(|v| {
        let with = v
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.default.is_some());
        with.map(|(at, c)| Defaulted {
            of: v.id,
            at,
            number: number(at),
            column: Cow::Owned(views::column(c)),
        })
    });
    (DEFAULTS..).zip(tables.chain(views))
}
