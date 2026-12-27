//! Entries under another number (decision OQ-122). An index keeps its id for good, as in Postgres, whatever is
//! written anew. Its entries go under a number of their own then, as the rows of its table do, so that who reads
//! those that were there goes on undisturbed. These numbers are not taken from the ids: what a database defines
//! later has the same ids as in one where nothing was written anew.

use pscale_exec::types::Datum;
use pscale_sql::IndexDef;
use pscale_sql::search::SearchIndex;
use pscale_store::Txn;

use crate::stored::{Cursor, FORMAT_MOVED, MOVED, UNREADY, corrupt, id_datum};
use crate::table::Table;
use crate::{Database, Error};

impl Database {
    /// The number that the entries of index `id` of `table` are stored under, if that is not its id.
    async fn moved(&self, txn: &Txn, table: u32, id: u32) -> Result<Option<u32>, Error> {
        let key = [table, id].map(id_datum);
        let Some(row) = MOVED.latest(txn, self.id(), &key).await? else {
            return Ok(None);
        };
        let [.., number] = read_moved(row)?;
        Ok(Some(number))
    }

    /// Gives what index `id` of `table` has a new number, and returns the one before.
    async fn move_one(&self, txn: &Txn, table: u32, id: u32) -> Result<u32, Error> {
        self.raise_format(txn, FORMAT_MOVED).await?;
        // Its next number is a greater one, so that this one needs no mark to be nobody's again.
        let was = self.moved(txn, table, id).await?;
        let row = [table, id, self.take_number(txn)?].map(id_datum);
        MOVED.put(txn, self.id(), &row)?;
        Ok(was.unwrap_or(id))
    }

    /// Index `id` of `table` goes: the number of its entries, which nothing gets again.
    pub(crate) async fn forget_moved(&self, txn: &Txn, table: u32, id: u32) -> Result<u32, Error> {
        let Some(old) = self.moved(txn, table, id).await? else {
            return Ok(id);
        };
        txn.write(&MOVED.key(self.id(), &[table, id].map(id_datum))?, None)?;
        self.mark(txn, old)?;
        Ok(old)
    }

    /// `index` of `table`, whose rows are written anew, has no entries from now on. An older snapshot reads
    /// neither.
    pub(crate) async fn index_anew(
        &self,
        txn: &Txn,
        table: &Table,
        index: &IndexDef,
    ) -> Result<(), Error> {
        if table.is_divided() {
            return Ok(());
        }
        let of = table.def.id;
        let (old, heap) = (
            self.move_one(txn, of, index.id).await?,
            table.rows.stored_under()?,
        );
        if table.unready.contains(&index.id) {
            // It lacks none now. Its row is written anew, as where a build ends, so that an older snapshot sees
            // that it is later.
            let key = [of, index.id].map(id_datum);
            txn.write(&UNREADY.key(self.id(), &key)?, None)?;
            self.put_index(txn, of, index, false)?;
        }
        self.replace(txn, (of, table.group), (old, heap)).await
    }

    /// What `index` of `table` says of the rows, whose number it has in it, is over: it is built anew.
    pub(crate) async fn search_anew(
        &self,
        txn: &Txn,
        table: &Table,
        index: &SearchIndex,
    ) -> Result<(), Error> {
        self.move_one(txn, table.def.id, index.id).await?;
        Ok(())
    }
}

/// Reads a row of [`MOVED`]: the table, the index and its number.
pub(crate) fn read_moved(row: Vec<Datum>) -> Result<[u32; 3], Error> {
    let mut c = Cursor::new(row);
    let [table, id, number] = [c.id()?, c.id()?, c.id()?];
    // 0 stands for its id.
    match number {
        0 => Err(corrupt()),
        _ => Ok([table, id, number]),
    }
}
