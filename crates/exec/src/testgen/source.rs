//! An in-memory table source: row values held per table id, for tests,
//! the oracle and benchmarks.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result};
use crate::ops::{Found, KeyEnd, RowCursor, TableSource, ToLock};
use crate::plan::{IndexRef, TableRef};
use crate::row::{decode_into, encode};
use crate::scalar::ops::cmp;
use crate::types::Datum;

/// Encoded rows one after the other, as a block of a file has them.
#[derive(Clone, Default)]
struct Rows {
    data: Vec<u8>,
    ends: Vec<usize>,
}

impl Rows {
    fn push(&mut self, row: &[u8]) {
        self.data.extend_from_slice(row);
        self.ends.push(self.data.len());
    }

    fn get(&self, i: usize) -> Option<&[u8]> {
        let to = *self.ends.get(i)?;
        let from = i.checked_sub(1).map_or(0, |i| self.ends[i]);
        Some(&self.data[from..to])
    }
}

/// Tables of encoded rows.
pub struct MemSource {
    tables: BTreeMap<u64, Arc<Rows>>,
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

    fn cursor(&self, rows: Arc<Rows>) -> Box<dyn RowCursor + Send> {
        Box::new(Cursor {
            end: rows.ends.len(),
            rows,
            at: 0,
            part: self.part,
        })
    }

    /// Adds `rows` to `table`, encoded under its columns.
    pub fn insert(&mut self, table: &TableRef, rows: &[Vec<Datum>]) -> Result<()> {
        let t = Arc::make_mut(self.tables.entry(table.id).or_default());
        let mut row = Vec::new();
        for r in rows {
            row.clear();
            encode(r, &table.columns, &mut row)?;
            t.push(&row);
        }
        Ok(())
    }

    fn rows(&self, table: &TableRef) -> Result<&Arc<Rows>> {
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
    ) -> Result<Rows> {
        let rows = self.rows(table)?;
        let mut out: Vec<(Vec<Datum>, &[u8])> = Vec::new();
        for bytes in (0..).map_while(|i| rows.get(i)) {
            let mut cols = table
                .columns
                .iter()
                .map(|f| Column::with_capacity(f.ty, 1))
                .collect::<Result<Vec<_>>>()?;
            decode_into(bytes, &table.columns, &vec![true; cols.len()], &mut cols)?;
            let row = Batch::new(cols, 1).row(0);
            let key: Vec<Datum> = columns.iter().map(|&c| row[c].clone()).collect();
            if keep(&key) {
                out.push((key, bytes));
            }
        }
        out.sort_by(|(a, _), (b, _)| compare(a, b));
        let mut found = Rows::default();
        out.iter().for_each(|(_, r)| found.push(r));
        Ok(found)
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

/// How many bytes of rows are lent at once, as the store does.
const LENT: usize = 64 << 10;

struct Cursor {
    rows: Arc<Rows>,
    at: usize,
    end: usize,
    part: usize,
}

impl RowCursor for Cursor {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let r = self.rows.get(self.at).filter(|_| self.at < self.end);
        self.at += 1;
        Ok(r)
    }

    fn turn(&mut self) -> Result<()> {
        let mut back = Rows::default();
        let rows = (0..self.rows.ends.len()).rev();
        rows.filter_map(|i| self.rows.get(i))
            .for_each(|r| back.push(r));
        self.rows = Arc::new(back);
        Ok(())
    }

    fn lends(&self) -> bool {
        true
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        let (first, ends) = (self.at.min(self.end), &self.rows.ends[..self.end]);
        let start = first.checked_sub(1).map_or(0, |i| ends[i]);
        let end = ends.len().min(first + max);
        let mut to = first;
        while to < end && (to == first || ends[to - 1] - start < LENT) {
            to += 1;
        }
        if to > first {
            let mut from = start;
            rows.extend(ends[first..to].iter().map(|&end| {
                let row = &self.rows.data[from..end];
                from = end;
                row
            }));
        }
        self.at = to;
        Ok(())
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
        let Some(r) = found.get(0) else {
            return Ok(false);
        };
        row.clear();
        row.extend_from_slice(r);
        Ok(true)
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        let rows = self.select(table, &index.columns, |k| {
            keys.iter().any(|key| compare(&k[..key.len()], key).is_eq())
        })?;
        Ok(self.cursor(Arc::new(rows)))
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

    /// Nobody else locks or changes its rows.
    fn lock(&self, of: ToLock<'_>, want: usize) -> Result<Vec<Found>> {
        Ok(vec![Found::Same; want.min(of.rows.len())])
    }
}
