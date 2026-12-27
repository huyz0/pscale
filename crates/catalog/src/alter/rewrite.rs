//! What an `ALTER TABLE` that writes all rows anew does to the catalog. The rows go under a new number, so
//! that who reads those there were goes on undisturbed, and so do the entries of the indexes that they no
//! longer fit.

use std::sync::Arc;

use pscale_sql::search::SearchIndex;
use pscale_sql::types::SqlType;
use pscale_sql::{IndexDef, SqlError};
use pscale_store::Txn;

use super::Change;
use crate::define::exists;
use crate::depend::index_called;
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
            .rows_anew(self.txn, table, from.def.columns.len(), self.by.path)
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
        let id = { self.db }
            .index_anew(self.txn, table, index, self.by.path)
            .await?;
        self.out.indexes.retain(|i| *i != index.id);
        self.out.indexes.push(id);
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
        path: &[String],
    ) -> Result<(), Error> {
        let (of, old) = (table.def.id, table.rows.stored_under()?);
        let heap = self.take_id(txn)?;
        HEAPS.put(txn, self.id(), &[id_datum(of), id_datum(heap)])?;
        if old != 0 {
            self.mark(txn, old)?;
        }
        self.forget_added_before(txn, of, width).await?;
        self.replace(txn, (of, table.group), (old, heap)).await?;
        // What it says of the rows has their number in it.
        for i in &table.searches {
            let id = self.take_id(txn)?;
            self.is_unnamed(txn, table, (i.id, &i.name), path).await?;
            self.hand_comments(txn, of, (i.id, id)).await?;
            self.forget_search(txn, (of, &table.def.schema), (i.id, &i.name))
                .await?;
            self.claim_again(txn, table, (id, &i.name)).await?;
            self.put_search(txn, of, &SearchIndex { id, ..i.clone() })?;
        }
        Ok(())
    }

    /// `index` of `table` has no entries from now on, under a new number, which is returned.
    pub(crate) async fn index_anew(
        &self,
        txn: &Txn,
        table: &Table,
        index: &IndexDef,
        path: &[String],
    ) -> Result<u32, Error> {
        let id = self.take_id(txn)?;
        self.refer_by(txn, index.id, id).await?;
        self.is_unnamed(txn, table, (index.id, &index.name), path)
            .await?;
        self.hand_comments(txn, table.def.id, (index.id, id))
            .await?;
        self.link_again(txn, table.def.id, index.id, Some(id))
            .await?;
        self.forget_index(txn, table, (index.id, &index.name))
            .await?;
        self.claim_again(txn, table, (id, &index.name)).await?;
        let constraint = table.unique_constraints.contains(&index.name);
        let new = IndexDef {
            id,
            ..index.clone()
        };
        self.put_index(txn, table.def.id, &new, constraint)?;
        Ok(id)
    }

    /// Takes the name of an index that was let go for the one in its place.
    async fn claim_again(
        &self,
        txn: &Txn,
        table: &Table,
        (id, name): (u32, &str),
    ) -> Result<(), Error> {
        let of = &table.def;
        match self.claim(txn, &of.schema, name, id, of.id).await? {
            true => Ok(()),
            false => Err(exists(name)),
        }
    }

    /// An index gets another number, by which no expression may name it.
    async fn is_unnamed(
        &self,
        txn: &Txn,
        table: &Table,
        (id, name): (u32, &str),
        path: &[String],
    ) -> Result<(), Error> {
        let of = [(id, index_called(path, &table.def.schema, name))];
        match self.uses_of(txn, &of, &[], path).await?.is_empty() {
            true => Ok(()),
            false => {
                let e = "rebuilding an index that a default, a CHECK or a view names";
                Err(SqlError::unsupported(e).into())
            }
        }
    }
}
