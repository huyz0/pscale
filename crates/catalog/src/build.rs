//! The entries of a new index: what `CREATE INDEX` writes once the table's lock keeps writers out.

mod entries;

use std::sync::Arc;

use pscale_exec::batch::Column;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::row::Decoder;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::{IndexDef, SqlError, SqlState};
use pscale_store::{At, Chunk, Txn, blocking};
use pscale_txn::{Added, SheetWriter, View};

pub(crate) use entries::Entries;

use crate::define::key_text;
use crate::entry::{index_entry, own_columns};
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

/// How many rows are read at once.
const TOGETHER: usize = 128;

/// Makes the entries of an index from rows as they are stored.
pub(crate) struct Builder<'a> {
    db: u64,
    table: &'a Table,
    index: &'a IndexDef,
    decoder: Decoder,
    /// The columns that the index has.
    wanted: Vec<bool>,
    columns: Vec<Column>,
    row: Vec<Datum>,
    /// A row that was stored without its last columns.
    whole: Vec<u8>,
}

impl<'a> Builder<'a> {
    pub(crate) fn new(db: u64, table: &'a Table, index: &'a IndexDef) -> Result<Self, Error> {
        let fields = &table.rows.columns;
        let mut wanted = vec![false; fields.len()];
        for c in &index.columns {
            wanted[*c] = true;
        }
        Ok(Self {
            db,
            table,
            index,
            decoder: Decoder::new(fields, &wanted)?,
            columns: fields
                .iter()
                .map(|f| Column::with_capacity(f.ty, TOGETHER))
                .collect::<Result<_, _>>()?,
            row: vec![Datum::Null; fields.len()],
            wanted,
            whole: Vec::new(),
        })
    }

    /// Reads what the index needs of stored rows, in place of what it read before. If one is not as it should
    /// be, those before it are there: how many there are.
    fn read<'r>(&mut self, stored: impl Iterator<Item = &'r [u8]>) -> (usize, Result<(), Error>) {
        for c in &mut self.columns {
            c.values.clear();
            c.validity = None;
        }
        let (mut n, mut read) = (0, Ok(()));
        for mut stored in stored {
            if let Some(short) = &self.table.rows.short
                && short.is_short(stored)
            {
                self.whole.clear();
                read = short.complete(stored, &mut self.whole);
                stored = &self.whole;
            }
            read = read.and_then(|()| self.decoder.row(stored, &mut self.columns));
            if read.is_err() {
                break;
            }
            n += 1;
        }
        match read {
            Ok(()) => self.decoder.finish(&mut self.columns),
            Err(_) => self.decoder.restart(),
        }
        (n, read.map_err(Error::from))
    }

    /// Takes the row at `at` of those that are read.
    fn take(&mut self, at: usize) {
        for (i, _) in self.wanted.iter().enumerate().filter(|(_, w)| **w) {
            self.row[i] = self.columns[i].datum(at);
        }
    }

    /// Writes the entry of the row that is `stored` under `own` over `key` and `value`: whether one row only may
    /// have that key.
    pub(crate) fn entry(
        &mut self,
        (own, stored): (&[u8], &[u8]),
        (key, value): (&mut Vec<u8>, &mut Vec<u8>),
    ) -> Result<bool, Error> {
        self.read(std::iter::once(stored)).1?;
        self.take(0);
        let rows = &self.table.rows;
        Ok(index_entry(
            key, value, self.db, rows, self.index, &self.row, own,
        )?)
    }

    /// Adds the entries for the rows of `chunk` from that at `from` to `to` until it is full. Returns how many
    /// of the chunk's are done, with why it failed at the next one.
    pub(crate) fn entries(
        &mut self,
        chunk: &Chunk,
        from: usize,
        to: &mut Entries,
    ) -> (usize, Result<(), Error>) {
        let (mut key, mut value) = (Vec::new(), Vec::new());
        let mut done = from;
        while done < chunk.len() {
            let rows = |n: usize| (done..chunk.len()).take(n).map(|i| chunk.row(i).1);
            let (n, failed) = self.read(rows(TOGETHER));
            if failed.is_err() {
                // Its columns may hold a part of it.
                let (again, r) = self.read(rows(n));
                debug_assert_eq!((again, r.is_ok()), (n, true));
            }
            for at in 0..n {
                self.take(at);
                let (own, _) = chunk.row(done);
                let (db, rows) = (self.db, &self.table.rows);
                let made = index_entry(&mut key, &mut value, db, rows, self.index, &self.row, own);
                match made.and_then(|_| to.push(&key, &value)) {
                    Ok(true) => done += 1,
                    Ok(false) => return (done, Ok(())),
                    Err(e) => return (done, Err(e.into())),
                }
            }
            if failed.is_err() {
                return (done, failed);
            }
        }
        (done, Ok(()))
    }

    /// `stored` has the key of a row before it.
    pub(crate) fn duplicate(&mut self, stored: &[u8], style: &Style) -> Result<Error, Error> {
        self.read(std::iter::once(stored)).1?;
        self.take(0);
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
        let view = txn.look().await?;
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
pub(crate) async fn write(
    at: &At<'_>,
    view: View,
    entries: &Entries,
) -> Result<Option<Vec<u8>>, Error> {
    let mut sheet = SheetWriter::default();
    let mut left = entries.iter().peekable();
    while left.peek().is_some() {
        let mut same = None;
        while let Some((key, value, rises)) = left.peek() {
            let added = match rises {
                true => sheet.push_above(key, value),
                false => sheet.push(key, value),
            };
            match added {
                Added::Yes => _ = left.next(),
                Added::Full => break,
                Added::NotAbove => {
                    same = Some((*key, *value));
                    break;
                }
            }
        }
        let Some(sheet) = sheet.take().map(Arc::new) else {
            return Err(crate::stored::corrupt());
        };
        let there = at.write_sheet(view, &sheet).await?;
        if let Some((key, value)) = there.map(|i| sheet.row(i)).or(same) {
            return Ok(Some(own_columns(key, value)?.to_vec()));
        }
    }
    Ok(None)
}
