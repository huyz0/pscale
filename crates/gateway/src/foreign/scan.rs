//! All rows of a table as they are now, whatever the transaction's snapshot has.

use std::ops::Bound;
use std::pin::pin;

use pscale_catalog::{Table, key};
use pscale_exec::batch::Column;
use pscale_exec::plan::TableRef;
use pscale_exec::row::Decoder;
use pscale_exec::types::Datum;
use pscale_store::{At, Chunk};

use crate::error::Result;
use crate::run::Statement;

/// A pass over them, chunk by chunk.
pub(super) struct Newest<'a> {
    st: &'a Statement,
    rows: &'a TableRef,
    /// The columns that are read; the others are null.
    wanted: &'a [usize],
    range: key::KeyRange,
    chunk: Chunk,
    begun: bool,
    decoder: Decoder,
    columns: Vec<Column>,
    row: Vec<Datum>,
}

impl<'a> Newest<'a> {
    pub(super) fn new(st: &'a Statement, table: &'a Table, wanted: &'a [usize]) -> Result<Self> {
        let rows = &table.rows;
        let is: Vec<bool> = (0..rows.columns.len())
            .map(|c| wanted.contains(&c))
            .collect();
        let columns = rows.columns.iter().map(|f| Column::with_capacity(f.ty, 0));
        let mut prefix = Vec::with_capacity(key::PREFIX);
        key::begin(&mut prefix, st.db, table.def.id, rows.stored_under()?);
        Ok(Newest {
            st,
            rows,
            wanted,
            range: key::all(&prefix),
            chunk: Chunk::new(),
            begun: false,
            decoder: Decoder::new(&rows.columns, &is)?,
            columns: columns.collect::<pscale_exec::Result<Vec<_>>>()?,
            row: vec![Datum::Null; rows.columns.len()],
        })
    }

    /// Reads the next chunk of them; false if there are no more.
    pub(super) async fn next(&mut self, at: &At<'_>) -> Result<bool> {
        if self.begun && !self.chunk.more() {
            return Ok(false);
        }
        self.begun = true;
        fn of(b: &Bound<Vec<u8>>) -> Bound<&[u8]> {
            b.as_ref().map(|k| &**k)
        }
        let read = at.scan_latest(of(&self.range.0), of(&self.range.1), &mut self.chunk);
        self.st.stop.unless(pin!(read)).await?;
        self.columns.iter_mut().for_each(|c| c.keep(&[]));
        self.decoder.restart();
        for n in 0..self.chunk.len() {
            let row = self.chunk.row(n).1;
            match &self.rows.short {
                None => self.decoder.row(row, &mut self.columns)?,
                Some(s) => self
                    .decoder
                    .row(&s.whole(row.to_vec())?, &mut self.columns)?,
            }
        }
        self.decoder.finish(&mut self.columns);
        Ok(true)
    }

    /// How many rows the chunk has.
    pub(super) fn len(&self) -> usize {
        self.chunk.len()
    }

    /// The key of the `n`th.
    pub(super) fn key(&self, n: usize) -> &[u8] {
        self.chunk.row(n).0
    }

    /// The `n`th.
    pub(super) fn row(&mut self, n: usize) -> &[Datum] {
        for c in self.wanted {
            self.row[*c] = self.columns[*c].datum(n);
        }
        &self.row
    }
}
