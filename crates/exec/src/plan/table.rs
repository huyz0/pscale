//! The table that a node of a plan reads or writes.

use super::PhysicalPlan;
use crate::types::Field;

/// A table's identity and columns, as the catalog resolved them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRef {
    /// The table's id in its database's catalog.
    pub id: u64,
    /// Its name, for errors and `EXPLAIN`.
    pub name: String,
    /// What the query calls it instead, for `EXPLAIN`, whose plans alone have it.
    pub alias: Option<String>,
    /// Every column, in attribute order.
    pub columns: Vec<Field>,
    /// The primary key's columns, by ordinal in `columns`.
    pub primary_key: Vec<usize>,
    /// What stored rows read as that lack its last columns, if any may: a
    /// [`TableSource`](crate::ops::TableSource) gives none.
    pub short: Option<std::sync::Arc<crate::row::Short>>,
    /// Under which number its rows are stored, where each index has its own: 0 until an `ALTER TABLE`
    /// writes them anew.
    pub heap: u32,
    /// Which of the scans of a plan this is of, from 1, if the rows of its joins are counted
    /// ([`Piece`](crate::ops::Piece)); else 0.
    pub scan: u8,
}

impl TableRef {
    /// The [`heap`](Self::heap) of a table whose rows were written anew after the reader's snapshot,
    /// which sees none of them.
    pub const LATER: u32 = u32::MAX;

    /// The [`heap`](Self::heap) of a materialized view that nobody may read before it is refreshed.
    pub const UNFILLED: u32 = u32::MAX - 1;

    /// The [`heap`](Self::heap) of a table whose rows are those of its partitions
    /// ([`divide`](crate::divide)): a [`TableSource`](crate::ops::TableSource) reads them all.
    pub const DIVIDED: u32 = u32::MAX - 2;

    /// Whether its rows are those of its partitions.
    #[inline]
    pub fn is_divided(&self) -> bool {
        self.heap == Self::DIVIDED
    }

    /// The number that its rows are stored under, if the reader may see them.
    #[inline]
    pub fn stored_under(&self) -> crate::Result<u32> {
        if self.heap >= Self::DIVIDED {
            return Err(self.unseen());
        }
        Ok(self.heap)
    }

    #[cold]
    fn unseen(&self) -> crate::ExecError {
        if self.heap == Self::LATER {
            let e = "could not serialize access due to concurrent update";
            return crate::ExecError::new(crate::SqlState::Source("40001"), e);
        }
        if self.is_divided() {
            let e = "a table that is divided has no rows of its own";
            return crate::ExecError::new(crate::SqlState::InternalError, e);
        }
        let e = format!("materialized view \"{}\" has not been populated", self.name);
        crate::ExecError::new(crate::SqlState::Source("55000"), e)
            .with_hint("Use the REFRESH MATERIALIZED VIEW command.")
    }

    /// The stored `row` with all its columns.
    pub fn whole(&self, row: Vec<u8>) -> crate::Result<Vec<u8>> {
        match &self.short {
            Some(short) => short.whole(row),
            None => Ok(row),
        }
    }
}

impl PhysicalPlan {
    /// Adds the ids of the indexes that it names.
    pub(crate) fn indexes(&self, out: &mut Vec<u64>) {
        if let PhysicalPlan::IndexScan { index, .. }
        | PhysicalPlan::IndexProbe { index, .. }
        | PhysicalPlan::Keyed { index, .. } = self
            && !out.contains(&index.id)
        {
            out.push(index.id);
        }
        self.children().into_iter().for_each(|p| p.indexes(out));
    }

    /// Whether every materialized view that it reads may be read, which is asked before any row is,
    /// also where none would be.
    pub(crate) fn all_filled(&self) -> crate::Result<()> {
        match self {
            PhysicalPlan::SeqScan { table, .. }
            | PhysicalPlan::IndexScan { table, .. }
            | PhysicalPlan::IndexProbe { table, .. }
            | PhysicalPlan::PkGet { table, .. }
                if table.heap == TableRef::UNFILLED =>
            {
                Err(table.unseen())
            }
            _ => { self.children().into_iter() }.try_for_each(PhysicalPlan::all_filled),
        }
    }
}
