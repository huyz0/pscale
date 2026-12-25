//! The entries of a new index: what `CREATE INDEX` writes once the table's lock keeps writers out.

use pscale_exec::batch::Column;
use pscale_exec::row::Decoder;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::{IndexDef, SqlError, SqlState};
use pscale_store::{Chunk, Txn, blocking};
use pscale_txn::{RowOp, RowOps};

use crate::define::key_text;
use crate::entry::{index_entry, row_key};
use crate::key;
use crate::snapshot::Table;
use crate::{Database, Error, Violation};

/// Makes the entries of an index from rows as they are stored.
struct Builder<'a> {
    db: u64,
    table: &'a Table,
    index: &'a IndexDef,
    decoder: Decoder,
    /// The columns that the index or the primary key has.
    wanted: Vec<bool>,
    columns: Vec<Column>,
    row: Vec<Datum>,
    /// A row that was stored without its last columns.
    whole: Vec<u8>,
}

impl<'a> Builder<'a> {
    fn new(db: u64, table: &'a Table, index: &'a IndexDef) -> Result<Self, Error> {
        let fields = &table.rows.columns;
        let mut wanted = vec![false; fields.len()];
        for c in index.columns.iter().chain(&table.rows.primary_key) {
            wanted[*c] = true;
        }
        Ok(Self {
            db,
            table,
            index,
            decoder: Decoder::new(fields, &wanted)?,
            columns: fields
                .iter()
                .map(|f| Column::with_capacity(f.ty, 1))
                .collect::<Result<_, _>>()?,
            row: vec![Datum::Null; fields.len()],
            wanted,
            whole: Vec::new(),
        })
    }

    /// Reads what the index needs of a stored row.
    fn read(&mut self, stored: &[u8]) -> Result<(), Error> {
        for c in &mut self.columns {
            c.values.clear();
            c.validity = None;
        }
        let mut stored = stored;
        if let Some(short) = &self.table.rows.short
            && short.is_short(stored)
        {
            self.whole.clear();
            short.complete(stored, &mut self.whole)?;
            stored = &self.whole;
        }
        self.decoder.row(stored, &mut self.columns)?;
        self.decoder.finish(&mut self.columns);
        for (i, _) in self.wanted.iter().enumerate().filter(|(_, w)| **w) {
            self.row[i] = self.columns[i].datum(0);
        }
        Ok(())
    }

    /// Adds the writes of the entries for the rows of `chunk` to `ops`, one for each.
    fn entries(&mut self, chunk: &Chunk, ops: &mut RowOps) -> Result<(), Error> {
        let (mut own, mut key, mut value) = (Vec::new(), Vec::new(), Vec::new());
        let rows = &self.table.rows;
        for i in 0..chunk.len() {
            self.read(chunk.row(i).1)?;
            row_key(&mut own, self.db, rows, &self.row)?;
            let row = &self.row;
            let alone = index_entry(&mut key, &mut value, self.db, rows, self.index, row, &own)?;
            ops.push(match alone {
                true => RowOp::Fresh(&key, &value),
                false => RowOp::Put(&key, &value),
            });
        }
        Ok(())
    }

    /// `stored` has the key of a row before it.
    fn duplicate(&mut self, stored: &[u8], style: &Style) -> Result<Error, Error> {
        self.read(stored)?;
        let (table, index) = (self.table, self.index);
        let e = format!("could not create unique index \"{}\"", index.name);
        let key = key_text(&table.rows, &index.columns, &self.row, style);
        Ok(Error::Violation(Box::new(Violation {
            error: SqlError::new(SqlState::UNIQUE_VIOLATION, e)
                .with_detail(format!("{key} is duplicated.")),
            schema: table.def.schema.clone(),
            table: table.def.name.clone(),
            column: None,
            constraint: Some(index.name.clone()),
        })))
    }
}

impl Database {
    /// Makes the entries of an index that an `ALTER TABLE` left out, for the rows that are written now.
    pub async fn build_index(
        &self,
        txn: &Txn,
        (table, index): (u32, u32),
        style: &Style,
    ) -> Result<(), Error> {
        let table = self.table(txn, table).await?;
        let index = table.indexes.iter().find(|i| i.id == index);
        let index = index.ok_or_else(crate::stored::corrupt)?;
        self.build(txn, &table, index, style).await
    }

    /// Writes an entry for every row of `table`, as the newest commits and the transaction's own
    /// writes leave them; its lock keeps writers out. `style` prints a value in an error.
    pub(crate) async fn build(
        &self,
        txn: &Txn,
        table: &Table,
        index: &IndexDef,
        style: &Style,
    ) -> Result<(), Error> {
        let at = txn.at(table.group).await?;
        let view = txn.view()?;
        let mut prefix = Vec::with_capacity(key::PREFIX);
        key::begin(
            &mut prefix,
            self.id(),
            table.def.id,
            table.rows.stored_under()?,
        );
        let (start, end) = key::all(&prefix);
        let mut builder = Builder::new(self.id(), table, index)?;
        let (mut chunk, mut ops) = (Chunk::new(), RowOps::default());
        loop {
            let (start, end) = (start.as_ref(), end.as_ref());
            at.scan_latest(start.map(|v| &**v), end.map(|v| &**v), &mut chunk)
                .await?;
            ops.clear();
            // One that failed has added the rows before it, which may be duplicates.
            let added = blocking(|| builder.entries(&chunk, &mut ops));
            let (done, r) = at.run_rows(view, &ops, 0).await;
            r?;
            if done < ops.len() {
                // Nobody else writes under a new index's id: the key is one of its own.
                return Err(builder.duplicate(chunk.row(done).1, style)?);
            }
            added?;
            if !chunk.more() {
                return Ok(());
            }
        }
    }
}
