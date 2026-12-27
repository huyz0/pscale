//! What an `ALTER TABLE` that writes all rows anew does to the catalog. The rows go under a new number, so
//! that who reads those there were goes on undisturbed, and so do the entries of the indexes that they no
//! longer fit.

use std::sync::Arc;

use pscale_sql::types::SqlType;
use pscale_sql::{IndexDef, SqlError};
use pscale_store::Txn;

use super::Change;
use crate::stored::{HEAPS, id_datum};
use crate::table::Table;
use crate::{Database, Error};

/// A column whose values change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cast {
    /// The column by ordinal.
    pub column: usize,
    /// Its new type.
    pub ty: SqlType,
    /// The expression that gives them, over the row as it was.
    pub values: String,
}

/// How the rows of a table come to be written anew.
#[derive(Clone, Debug)]
pub struct Rewritten {
    /// The table that the rows there are belong to.
    pub from: Arc<Table>,
    /// The columns whose types change.
    pub casts: Vec<Cast>,
    /// Whether two rows may come to have one key.
    pub rekeyed: bool,
    /// For each column the one that it was, if they have other places now; none for one that is null.
    pub moved: Option<Vec<Option<usize>>>,
}

impl Change<'_> {
    /// The rows are to be written anew; `rekeyed` says that by another key.
    pub(super) async fn rewrite(&mut self, table: &Table, rekeyed: bool) -> Result<(), Error> {
        if let Some(r) = &mut self.out.rewritten {
            r.rekeyed |= rekeyed;
            return Ok(());
        }
        let Some(from) = self.found.clone() else {
            return Err(SqlError::internal("rows of no table").into());
        };
        self.db.lock_referring(self.txn, self.id).await?;
        if self.divided {
            return Ok(());
        }
        self.db
            .rows_anew(self.txn, table, from.def.columns.len())
            .await?;
        self.out.rewritten = Some(Rewritten {
            from,
            casts: Vec::new(),
            rekeyed,
            moved: None,
        });
        Ok(())
    }

    /// The entries of `index` of `table` are to be made anew, once the rows are.
    pub(super) async fn rebuild(&mut self, table: &Table, index: &IndexDef) -> Result<(), Error> {
        self.db.index_anew(self.txn, table, index).await?;
        self.out.indexes.retain(|i| *i != index.id);
        self.out.indexes.push(index.id);
        Ok(())
    }
}

impl Database {
    /// The rows of `table` lie under a new number from now on, and with them what a search index says of
    /// them. None of them lacks one of the first `width` columns.
    pub(crate) async fn rows_anew(
        &self,
        txn: &Txn,
        table: &Table,
        width: usize,
    ) -> Result<(), Error> {
        let (of, old) = (table.def.id, table.rows.stored_under()?);
        let heap = self.take_number(txn)?;
        HEAPS.put(txn, self.id(), &[id_datum(of), id_datum(heap)])?;
        if old != 0 {
            self.mark(txn, old)?;
        }
        self.forget_added_before(txn, of, width).await?;
        self.replace(txn, (of, table.group), (old, heap)).await?;
        for i in &table.searches {
            self.search_anew(txn, table, i).await?;
        }
        Ok(())
    }
}
