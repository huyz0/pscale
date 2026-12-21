//! An in-memory table source: row values held per table id, for tests,
//! the oracle and benchmarks.

use std::collections::BTreeMap;

use crate::error::{ExecError, Result};
use crate::ops::{RowCursor, TableSource};
use crate::plan::TableRef;
use crate::row::encode;
use crate::types::Datum;

/// Tables of encoded rows.
#[derive(Default)]
pub struct MemSource {
    tables: BTreeMap<u64, Vec<Vec<u8>>>,
}

impl MemSource {
    /// No tables.
    pub fn new() -> MemSource {
        MemSource::default()
    }

    /// Adds `rows` to `table`, encoded under its columns.
    pub fn insert(&mut self, table: &TableRef, rows: &[Vec<Datum>]) -> Result<()> {
        let t = self.tables.entry(table.id).or_default();
        for r in rows {
            let mut v = Vec::new();
            encode(r, &table.columns, &mut v)?;
            t.push(v);
        }
        Ok(())
    }
}

struct Cursor<'s> {
    rows: &'s [Vec<u8>],
    at: usize,
}

impl RowCursor for Cursor<'_> {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let r = self.rows.get(self.at).map(Vec::as_slice);
        self.at += 1;
        Ok(r)
    }
}

impl TableSource for MemSource {
    fn scan<'s>(&'s self, table: &TableRef) -> Result<Box<dyn RowCursor + 's>> {
        let rows = self.tables.get(&table.id).ok_or_else(|| {
            ExecError::new(
                crate::error::SqlState::UndefinedTable,
                format!("relation \"{}\" does not exist", table.name),
            )
        })?;
        Ok(Box::new(Cursor { rows, at: 0 }))
    }
}
