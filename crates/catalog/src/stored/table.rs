//! How the rows of a system table are read and written.

use std::ops::Bound;

use pscale_exec::row;
use pscale_exec::types::{Datum, Field, SqlType};
use pscale_store::{Chunk, Txn};

use super::{At, Rows, System, id_datum};
use crate::{Error, key};

impl System {
    pub(super) fn fields(&self) -> Vec<Field> {
        self.columns
            .iter()
            .map(|(n, kind)| Field::new(*n, SqlType::of(*kind), true))
            .collect()
    }

    /// The key of the row whose first columns are `values`.
    pub(crate) fn key(&self, db: u64, values: &[Datum]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(64);
        key::begin(&mut out, db, self.id, 0);
        for v in &values[..self.key] {
            key::push(&mut out, v)?;
        }
        Ok(out)
    }

    /// The value of `row`.
    pub(crate) fn value(&self, row: &[Datum]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(64);
        row::encode(row, &self.fields(), &mut out)?;
        Ok(out)
    }

    /// Writes `row`, whose object the transaction has locked or created.
    pub(crate) fn put(&self, txn: &Txn, db: u64, row: &[Datum]) -> Result<(), Error> {
        Ok(txn.write(&self.key(db, row)?, Some(&self.value(row)?))?)
    }

    /// The newest row with this key, the transaction's own first.
    pub(crate) async fn latest(
        &self,
        txn: &Txn,
        db: u64,
        key: &[Datum],
    ) -> Result<Option<Vec<Datum>>, Error> {
        let mut rows = Rows::new(self)?;
        let key = self.key(db, key)?;
        let found = txn.read_latest(&key, |v| v.map(|v| rows.push(v))).await?;
        found.transpose()?;
        rows.finish();
        Ok(rows.iter().next())
    }

    /// Every row in key order, or those whose key begins with the id `of`.
    pub(crate) async fn all(
        &self,
        txn: &Txn,
        db: u64,
        at: At,
        of: Option<u32>,
    ) -> Result<Rows, Error> {
        let mut prefix = Vec::with_capacity(2 * key::PREFIX);
        key::begin(&mut prefix, db, self.id, 0);
        if let Some(id) = of {
            key::push(&mut prefix, &id_datum(id))?;
        }
        let (start, end) = key::all(&prefix);
        let (start, end): (Bound<&[u8]>, Bound<&[u8]>) =
            (start.as_ref().map(|v| &**v), end.as_ref().map(|v| &**v));
        let mut rows = Rows::new(self)?;
        let mut chunk = Chunk::new();
        loop {
            match at {
                At::View(view) => txn.scan(view, start, end, &mut chunk).await?,
                At::Latest => txn.scan_latest(start, end, &mut chunk).await?,
            }
            for i in 0..chunk.len() {
                rows.push(chunk.row(i).1)?;
            }
            if !chunk.more() {
                break;
            }
        }
        rows.finish();
        Ok(rows)
    }
}
