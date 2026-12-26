//! The entries of a new index: what `CREATE INDEX` writes once the table's lock keeps writers out.

mod entries;

use pscale_exec::batch::Column;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::row::Decoder;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::{IndexDef, SqlError, SqlState};
use pscale_store::{At, Chunk, Txn, blocking};
use pscale_txn::{RowOp, RowOps, View};

use entries::Entries;

use crate::define::key_text;
use crate::entry::{index_entry, own_columns, row_key};
use crate::key;
use crate::table::Table;
use crate::{Database, Error, Violation};

/// What building an index may use, and how it prints a value in an error.
#[derive(Clone, Copy)]
pub struct Building<'a> {
    /// The memory that its entries are sorted in is held against this.
    pub memory: &'a MemoryBudget,
    /// See there.
    pub style: &'a Style,
}

/// About the most bytes of entries that are written at once.
const PIECE: usize = 256 << 10;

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

    /// Adds the entries for the rows of `chunk` from that at `from` to `to` until it is full. Returns how many
    /// of the chunk's are done, with why it failed at the next one.
    fn entries(
        &mut self,
        chunk: &Chunk,
        from: usize,
        to: &mut Entries,
    ) -> (usize, Result<(), Error>) {
        let (mut own, mut key, mut value) = (Vec::new(), Vec::new(), Vec::new());
        for i in from..chunk.len() {
            let mut entry = || {
                self.read(chunk.row(i).1)?;
                let (db, rows, row) = (self.db, &self.table.rows, &self.row);
                row_key(&mut own, db, rows, row)?;
                index_entry(&mut key, &mut value, db, rows, self.index, row, &own)?;
                Ok(to.push(&key, &value)?)
            };
            match entry() {
                Ok(true) => {}
                Ok(false) => return (i, Ok(())),
                Err(e) => return (i, Err(e)),
            }
        }
        (chunk.len(), Ok(()))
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
        by: Building<'_>,
    ) -> Result<(), Error> {
        let table = self.table(txn, table).await?;
        let index = table.indexes.iter().find(|i| i.id == index);
        let index = index.ok_or_else(crate::stored::corrupt)?;
        self.build(txn, &table, index, by).await
    }

    /// Writes an entry for every row of `table`, as the newest commits and the transaction's own
    /// writes leave them; its lock keeps writers out.
    pub(crate) async fn build(
        &self,
        txn: &Txn,
        table: &Table,
        index: &IndexDef,
        by: Building<'_>,
    ) -> Result<(), Error> {
        let at = txn.at_all(table.groups(), Vec::new).await?;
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
        let (mut chunk, mut entries) = (Chunk::new(), Entries::new(by.memory.reservation()));
        let mut done = 0;
        loop {
            if done == chunk.len() {
                let (start, end) = (start.as_ref(), end.as_ref());
                at.scan_latest(start.map(|v| &**v), end.map(|v| &**v), &mut chunk)
                    .await?;
                done = 0;
            }
            // One that failed has added the rows before it, which may be duplicates.
            let (now, added) = blocking(|| builder.entries(&chunk, done, &mut entries));
            done = now;
            if done == chunk.len() && chunk.more() {
                continue;
            }
            blocking(|| entries.sort());
            if let Some(own) = write(&at, view, &entries).await? {
                // Nobody else writes under a new index's id: the key is one of its own.
                prefix.extend_from_slice(&own);
                let row = { at.read_latest(&prefix, |row| row.map(<[u8]>::to_vec)) }.await?;
                let row = row.ok_or_else(crate::stored::corrupt)?;
                return Err(builder.duplicate(&row, by.style)?);
            }
            added?;
            if done == chunk.len() {
                return Ok(());
            }
            entries.clear();
        }
    }
}

/// Writes `entries` until one has a key that is there already: the key columns of its row, if there is such.
async fn write(at: &At<'_>, view: View, entries: &Entries) -> Result<Option<Vec<u8>>, Error> {
    let mut ops = RowOps::default();
    let mut left = entries.iter().peekable();
    while left.peek().is_some() {
        ops.clear();
        while ops.bytes() < PIECE
            && let Some((key, value)) = left.next()
        {
            ops.push(RowOp::Fresh(key, value));
        }
        let (done, r) = at.run_rows(view, &ops, 0).await;
        r?;
        if done < ops.len() {
            let RowOp::Fresh(key, value) = ops.get(done) else {
                return Err(crate::stored::corrupt());
            };
            return Ok(Some(own_columns(key, value)?.to_vec()));
        }
    }
    Ok(None)
}
