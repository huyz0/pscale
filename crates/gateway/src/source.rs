//! The executor's tables: rows of the store as one statement's view sees them.

use std::future::Future;
use std::ops::Bound;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use pscale_catalog::entry::row_of_entry;
use pscale_catalog::key;
use pscale_exec::ops::{KeyEnd, RowCursor, TableSource};
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::plan::program::{CHANGED_ROW, WRITTEN_ROWS};
use pscale_store::{Chunk, StoreError, Txn, blocking};
use pscale_txn::View;
use tokio::runtime::Handle;

use crate::written::Written;

/// Runs a store operation from the executor, which does not wait: almost always the operation
/// need not either, and otherwise the thread does, while the runtime moves its other tasks away.
fn settle<T>(work: impl Future<Output = std::result::Result<T, StoreError>>) -> Result<T> {
    wait(work).map_err(store_error)
}

fn wait<T>(work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(r) => r,
        Poll::Pending => tokio::task::block_in_place(|| Handle::current().block_on(work)),
    }
}

fn store_error(e: StoreError) -> ExecError {
    ExecError::new(SqlState::Source(e.sqlstate()), e.to_string())
}

fn corrupt(what: &str) -> ExecError {
    ExecError::new(SqlState::DataCorrupted, what)
}

/// A statement's tables.
pub(crate) struct Reader {
    pub(crate) txn: Arc<Txn>,
    pub(crate) view: View,
    pub(crate) db: u64,
    /// What [`CHANGED_ROW`] or [`WRITTEN_ROWS`] stands for.
    pub(crate) rows: Arc<Written>,
}

impl Reader {
    fn chunks(&self, (lo, hi): key::KeyRange) -> Chunks {
        Chunks {
            txn: Arc::clone(&self.txn),
            view: self.view,
            lo,
            hi,
            chunk: Chunk::new(),
            next: 0,
            begun: false,
        }
    }

    fn prefix(&self, table: &TableRef, index: u64) -> Vec<u8> {
        let mut prefix = Vec::with_capacity(key::PREFIX);
        // Ids are 32 bits wide in keys.
        key::begin(&mut prefix, self.db, table.id as u32, index as u32);
        prefix
    }
}

impl TableSource for Reader {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        if matches!(table.id, CHANGED_ROW | WRITTEN_ROWS) {
            let rows = Arc::clone(&self.rows);
            return Ok(Box::new(Kept { rows, next: 0 }));
        }
        Ok(Box::new(Rows(
            self.chunks(key::all(&self.prefix(table, 0))),
        )))
    }

    fn get(&self, table: &TableRef, values: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        let mut k = self.prefix(table, 0);
        if !key::find(&mut k, values)? {
            return Ok(false);
        }
        settle(self.txn.read(self.view, &k, |found| {
            row.clear();
            row.extend_from_slice(found.unwrap_or_default());
            found.is_some()
        }))
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        let chunks = self.chunks(key::range(&self.prefix(table, index.id), lo, hi)?);
        // The rows themselves are the primary key's index.
        if index.id == 0 {
            return Ok(Box::new(Rows(chunks)));
        }
        Ok(Box::new(Indexed::new(chunks)))
    }
}

/// A scan of the store, a chunk at a time.
struct Chunks {
    txn: Arc<Txn>,
    view: View,
    lo: Bound<Vec<u8>>,
    hi: Bound<Vec<u8>>,
    chunk: Chunk,
    next: usize,
    begun: bool,
}

impl Chunks {
    /// The next row's number in the chunk held.
    fn advance(&mut self) -> Result<Option<usize>> {
        while self.next == self.chunk.len() {
            if self.begun && !self.chunk.more() {
                return Ok(None);
            }
            let first = !std::mem::replace(&mut self.begun, true);
            self.next = 0;
            let (lo, hi) = (self.lo.as_ref(), self.hi.as_ref());
            let (lo, hi) = (lo.map(Vec::as_slice), hi.map(Vec::as_slice));
            let mut read = || settle(self.txn.scan(self.view, lo, hi, &mut self.chunk));
            // A scan past its first chunk is long.
            if first { read() } else { blocking(read) }?;
        }
        self.next += 1;
        Ok(Some(self.next - 1))
    }

    /// Ends the scan with the chunk held and gives the rest of it in parts, each a scan of its
    /// own; none if it is short.
    fn split(&mut self) -> Vec<Chunks> {
        let Some(last) = self.chunk.last().map(<[u8]>::to_vec) else {
            return Vec::new();
        };
        let hi = self.hi.as_ref().map(Vec::as_slice);
        let cuts = blocking(|| wait(self.txn.cuts(Bound::Excluded(&last), hi)));
        if cuts.is_empty() {
            return Vec::new();
        }
        self.chunk.end();
        let mut lo = last;
        let ends = cuts.into_iter().map(Bound::Included);
        ends.chain([self.hi.clone()])
            .map(|hi| {
                let next = match &hi {
                    Bound::Included(end) | Bound::Excluded(end) => end.clone(),
                    Bound::Unbounded => Vec::new(),
                };
                Chunks {
                    txn: Arc::clone(&self.txn),
                    view: self.view,
                    lo: Bound::Excluded(std::mem::replace(&mut lo, next)),
                    hi,
                    chunk: Chunk::whole(),
                    next: 0,
                    begun: false,
                }
            })
            .collect()
    }
}

type Cursor = Box<dyn RowCursor + Send>;

/// Every row of a table, or a range of its primary key.
struct Rows(Chunks);

impl RowCursor for Rows {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        Ok(self.0.advance()?.map(|i| self.0.chunk.row(i).1))
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.0.split();
        Ok(parts
            .into_iter()
            .map(|c| Box::new(Rows(c)) as Cursor)
            .collect())
    }
}

/// The rows that a range of index entries stands for.
struct Indexed {
    entries: Chunks,
    key: Vec<u8>,
    row: Vec<u8>,
}

impl Indexed {
    fn new(entries: Chunks) -> Self {
        Indexed {
            entries,
            key: Vec::new(),
            row: Vec::new(),
        }
    }
}

impl RowCursor for Indexed {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let Some(i) = self.entries.advance()? else {
            return Ok(None);
        };
        let (entry, value) = self.entries.chunk.row(i);
        row_of_entry(&mut self.key, entry, value)?;
        let row = &mut self.row;
        let found = settle(
            self.entries
                .txn
                .read(self.entries.view, &self.key, |found| {
                    row.clear();
                    row.extend_from_slice(found.unwrap_or_default());
                    found.is_some()
                }),
        )?;
        if !found {
            return Err(corrupt("an index entry without its row"));
        }
        Ok(Some(&self.row))
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.entries.split();
        Ok(parts
            .into_iter()
            .map(|c| Box::new(Indexed::new(c)) as Cursor)
            .collect())
    }
}

/// Rows in memory.
struct Kept {
    rows: Arc<Written>,
    next: usize,
}

impl RowCursor for Kept {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        self.next += 1;
        Ok(self.rows.get(self.next - 1).map(Vec::as_slice))
    }
}
