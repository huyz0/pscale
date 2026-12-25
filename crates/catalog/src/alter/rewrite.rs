//! What an `ALTER TABLE` that writes all rows anew does to the catalog. The rows go under a new number, so
//! that who reads those there were goes on undisturbed, and so do the entries of the indexes that they no
//! longer fit.

use std::sync::Arc;

use pscale_sql::search::SearchIndex;
use pscale_sql::types::SqlType;
use pscale_sql::{IndexDef, SqlError};

use super::Change;
use crate::Error;
use crate::define::exists;
use crate::depend::index_called;
use crate::snapshot::Table;
use crate::stored::{HEAPS, id_datum};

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
}

impl Change<'_> {
    /// The rows are to be written anew; `rekeyed` says that by another key.
    pub(super) async fn rewrite(&mut self, table: &Table, rekeyed: bool) -> Result<(), Error> {
        if let Some(r) = &mut self.out.rewritten {
            r.rekeyed |= rekeyed;
            return Ok(());
        }
        let (db, txn, old) = (self.db, self.txn, table.rows.stored_under()?);
        let Some(from) = self.found.clone() else {
            return Err(SqlError::internal("rows of no table").into());
        };
        db.lock_referring(txn, self.id).await?;
        let heap = db.take_id()?;
        HEAPS.put(txn, db.id(), &[id_datum(self.id), id_datum(heap)])?;
        if old != 0 {
            db.mark(txn, old)?;
        }
        db.forget_added_before(txn, self.id, from.def.columns.len())
            .await?;
        let of = (self.id, table.group);
        db.read_as_rows(txn, of, (old, heap)).await?;
        self.out.rewritten = Some(Rewritten {
            from,
            casts: Vec::new(),
            rekeyed,
        });
        // What it says of the rows has their number in it.
        for i in &table.searches {
            let id = db.take_id()?;
            self.is_unnamed(table, (i.id, &i.name)).await?;
            db.forget_search(txn, (self.id, &table.def.schema), (i.id, &i.name))
                .await?;
            self.claim_again(table, (id, &i.name)).await?;
            db.put_search(txn, self.id, &SearchIndex { id, ..i.clone() })?;
        }
        Ok(())
    }

    /// The entries of `index` of `table` are to be made anew, once the rows are.
    pub(super) async fn rebuild(&mut self, table: &Table, index: &IndexDef) -> Result<(), Error> {
        let (db, txn) = (self.db, self.txn);
        let id = db.take_id()?;
        self.refer_by(index.id, id).await?;
        self.is_unnamed(table, (index.id, &index.name)).await?;
        db.forget_index(txn, table, (index.id, &index.name)).await?;
        self.claim_again(table, (id, &index.name)).await?;
        let constraint = table.unique_constraints.contains(&index.name);
        let new = IndexDef {
            id,
            ..index.clone()
        };
        db.put_index(txn, self.id, &new, constraint)?;
        self.out.indexes.retain(|i| *i != index.id);
        self.out.indexes.push(id);
        Ok(())
    }

    /// Takes the name of an index that was let go for the one in its place.
    async fn claim_again(&self, table: &Table, (id, name): (u32, &str)) -> Result<(), Error> {
        let schema = &table.def.schema;
        match self.db.claim(self.txn, schema, name, id, self.id).await? {
            true => Ok(()),
            false => Err(exists(name)),
        }
    }

    /// An index gets another number, by which no expression may name it.
    async fn is_unnamed(&self, table: &Table, (id, name): (u32, &str)) -> Result<(), Error> {
        let of = [(id, index_called(self.by.path, &table.def.schema, name))];
        match self
            .db
            .uses_of(self.txn, &of, &[], self.by.path)
            .await?
            .is_empty()
        {
            true => Ok(()),
            false => {
                let e = "rebuilding an index that a default, a CHECK or a view names";
                Err(SqlError::unsupported(e).into())
            }
        }
    }
}
