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
#[derive(Default)]
pub struct MemSource {
    tables: BTreeMap<u64, Arc<Vec<Vec<u8>>>>,
}

impl MemSource {
    /// No tables.
    pub fn new() -> MemSource {
        MemSource::default()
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
}

impl RowCursor for Cursor {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let r = self.rows.get(self.at).map(Vec::as_slice);
        self.at += 1;
        Ok(r)
    }
}

impl TableSource for MemSource {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        let rows = Arc::clone(self.rows(table)?);
        Ok(Box::new(Cursor { rows, at: 0 }))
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
        Ok(Box::new(Cursor { rows, at: 0 }))
    }
}
