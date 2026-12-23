//! An in-memory table source: row values held per table id, for tests,
//! the oracle and benchmarks.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result};
use crate::ops::{KeyEnd, RowCursor, TableSource};
use crate::plan::{IndexRef, TableRef};
use crate::row::{decode_into, encode};
use crate::scalar::ops::cmp;
use crate::types::Datum;

/// Tables of encoded rows.
pub struct MemSource {
    tables: BTreeMap<u64, Arc<Vec<Vec<u8>>>>,
    part: usize,
}

impl Default for MemSource {
    fn default() -> MemSource {
        MemSource {
            tables: BTreeMap::new(),
            part: 16 << 10,
        }
    }
}

impl MemSource {
    /// No tables.
    pub fn new() -> MemSource {
        MemSource::default()
    }

    /// Scans are cut into parts of `rows` rows.
    pub fn with_parts(mut self, rows: usize) -> MemSource {
        self.part = rows;
        self
    }

    fn cursor(&self, rows: Arc<Vec<Vec<u8>>>) -> Box<dyn RowCursor + Send> {
        Box::new(Cursor {
            end: rows.len(),
            rows,
            at: 0,
            part: self.part,
        })
    }

    /// Adds `rows` to `table`, encoded under its columns.
    pub fn insert(&mut self, table: &TableRef, rows: &[Vec<Datum>]) -> Result<()> {
        let t = Arc::make_mut(self.tables.entry(table.id).or_default());
        for r in rows {
            let mut v = Vec::new();
            encode(r, &table.columns, &mut v)?;
            t.push(v);
        }
        Ok(())
    }

    fn rows(&self, table: &TableRef) -> Result<&Arc<Vec<Vec<u8>>>> {
        self.tables.get(&table.id).ok_or_else(|| {
            ExecError::new(
                crate::error::SqlState::UndefinedTable,
                format!("relation \"{}\" does not exist", table.name),
            )
        })
    }

    /// The rows for which `keep` holds of their values in `columns`, in
    /// those columns' order: the slow way every index must agree with.
    fn select(
        &self,
        table: &TableRef,
        columns: &[usize],
        keep: impl Fn(&[Datum]) -> bool,
    ) -> Result<Vec<Vec<u8>>> {
        let mut out: Vec<(Vec<Datum>, Vec<u8>)> = Vec::new();
        for bytes in self.rows(table)?.iter() {
            let mut cols = table
                .columns
                .iter()
                .map(|f| Column::with_capacity(f.ty, 1))
                .collect::<Result<Vec<_>>>()?;
            decode_into(bytes, &table.columns, &vec![true; cols.len()], &mut cols)?;
            let row = Batch::new(cols, 1).row(0);
            let key: Vec<Datum> = columns.iter().map(|&c| row[c].clone()).collect();
            if keep(&key) {
                out.push((key, bytes.clone()));
            }
        }
        out.sort_by(|(a, _), (b, _)| compare(a, b));
        Ok(out.into_iter().map(|(_, r)| r).collect())
    }
}

/// Key order, nulls last.
fn compare(a: &[Datum], b: &[Datum]) -> Ordering {
    let one = |(a, b): (&Datum, &Datum)| match (a.is_null(), b.is_null()) {
        (false, false) => cmp(a, b),
        (a, b) => a.cmp(&b),
    };
    a.iter()
        .zip(b)
        .map(one)
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

struct Cursor {
    rows: Arc<Vec<Vec<u8>>>,
    at: usize,
    end: usize,
    part: usize,
}

impl RowCursor for Cursor {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let r = self.rows[..self.end].get(self.at).map(Vec::as_slice);
        self.at += 1;
        Ok(r)
    }

    fn split(&mut self) -> Result<Vec<Box<dyn RowCursor + Send>>> {
        let end = self.end;
        self.end = self.at.min(end);
        let starts = (self.end..end).step_by(self.part);
        let part = |at: usize| {
            Box::new(Cursor {
                rows: Arc::clone(&self.rows),
                at,
                end: end.min(at + self.part),
                part: self.part,
            }) as Box<dyn RowCursor + Send>
        };
        Ok(starts.map(part).collect())
    }
}

impl TableSource for MemSource {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        let rows = Arc::clone(self.rows(table)?);
        Ok(self.cursor(rows))
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        let same = |k: &[Datum]| compare(k, key).is_eq();
        let found = self.select(table, &table.primary_key, same)?;
        let Some(r) = found.into_iter().next() else {
            return Ok(false);
        };
        *row = r;
        Ok(true)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        let inside = |k: &[Datum], end: Option<KeyEnd<'_>>, side: Ordering| {
            end.is_none_or(|e| {
                let k = &k[..e.values.len()];
                let o = compare(k, e.values);
                !k.iter().any(Datum::is_null) && (o == side || (e.inclusive && o.is_eq()))
            })
        };
        let rows = self.select(table, &index.columns, |k| {
            inside(k, lo, Ordering::Greater) && inside(k, hi, Ordering::Less)
        })?;
        let rows = Arc::new(rows);
        Ok(self.cursor(rows))
    }
}
