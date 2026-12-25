//! The table that a node of a plan reads or writes.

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
}

impl TableRef {
    /// The [`heap`](Self::heap) of a table whose rows were written anew after the reader's snapshot,
    /// which sees none of them.
    pub const LATER: u32 = u32::MAX;

    /// The number that its rows are stored under, if the reader may see them.
    #[inline]
    pub fn stored_under(&self) -> crate::Result<u32> {
        if self.heap == Self::LATER {
            let e = "could not serialize access due to concurrent update";
            return Err(crate::ExecError::new(crate::SqlState::Source("40001"), e));
        }
        Ok(self.heap)
    }

    /// The stored `row` with all its columns.
    pub fn whole(&self, row: Vec<u8>) -> crate::Result<Vec<u8>> {
        match &self.short {
            Some(short) => short.whole(row),
            None => Ok(row),
        }
    }
}
