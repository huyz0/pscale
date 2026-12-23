//! The executor's tables: rows of the store as one statement's view sees them.

use std::future::Future;
use std::ops::Bound;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use pscale_catalog::entry::row_of_entry;
use pscale_catalog::{Snapshot, key};
use pscale_exec::interrupt::Reason;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::ops::{KeyEnd, RowCursor, TableSource};
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::plan::program::{CHANGED_ROW, WRITTEN_ROWS};
use pscale_store::{Chunk, StoreError, Txn, blocking};
use pscale_txn::View;
use tokio::runtime::Handle;

use crate::ahead::Ahead;
use crate::stop::Stop;
use crate::written::Written;

/// Runs a store operation from the executor, which does not wait: almost always the operation
/// need not either, and otherwise the thread does, while the runtime moves its other tasks away.
/// A wait for a commit in another group lasts as long as that group is without a leader, so the
/// statement can be stopped in it.
fn settle<T>(
    stop: &Stop,
    work: impl Future<Output = std::result::Result<T, StoreError>>,
) -> Result<T> {
    let mut work = pin!(work);
    let r = match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(r) => r,
        Poll::Pending => {
            let work = stop.or_stopped(work);
            let r = tokio::task::block_in_place(|| Handle::current().block_on(work));
            r.map_err(Reason::error)?
        }
    };
    r.map_err(store_error)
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
    pub(crate) stop: Arc<Stop>,
    pub(crate) view: View,
    /// A row at that view that is here already.
    pub(crate) ahead: Option<Arc<Ahead>>,
    pub(crate) db: u64,
    /// Where its tables are, and what pays for rows on their way from another node; none if all
    /// are in the transaction's own group.
    pub(crate) places: Option<(Arc<Snapshot>, MemoryBudget)>,
    /// What [`CHANGED_ROW`] or [`WRITTEN_ROWS`] stands for.
    pub(crate) rows: Arc<Written>,
}

impl Reader {
    /// The group of `table`, unless all are in the transaction's own.
    fn group_of(&self, table: &TableRef) -> Result<Option<u64>> {
        let Some((c, _)) = &self.places else {
            return Ok(None);
        };
        let table = u32::try_from(table.id).ok().and_then(|id| c.by_id(id));
        let table = table.ok_or_else(|| corrupt("a table that the catalog lacks"))?;
        Ok(Some(table.group))
    }

    fn rows_of(&self, table: &TableRef) -> Result<InGroup> {
        Ok(InGroup {
            txn: Arc::clone(&self.txn),
            stop: Arc::clone(&self.stop),
            group: self.group_of(table)?,
        })
    }

    fn chunks(&self, table: &TableRef, (lo, hi): key::KeyRange) -> Result<Chunks> {
        Ok(Chunks {
            rows: self.rows_of(table)?,
            view: self.view,
            lo,
            hi,
            chunk: Chunk::new(),
            next: 0,
            begun: false,
            held: (self.places.as_ref()).map(|(_, budget)| budget.reservation()),
        })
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
            self.chunks(table, key::all(&self.prefix(table, 0)))?,
        )))
    }

    fn get(&self, table: &TableRef, values: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        let mut k = self.prefix(table, 0);
        if !key::find(&mut k, values)? {
            return Ok(false);
        }
        if let Some(a) = self.ahead.as_ref().filter(|a| a.key == k) {
            row.clear();
            row.extend_from_slice(a.row.as_deref().unwrap_or_default());
            return Ok(a.row.is_some());
        }
        let of = (&*self.txn, &*self.stop, self.group_of(table)?);
        read(of, self.view, &k, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        let range = key::range(&self.prefix(table, index.id), lo, hi)?;
        let chunks = self.chunks(table, range)?;
        // The rows themselves are the primary key's index.
        if index.id == 0 {
            return Ok(Box::new(Rows(chunks)));
        }
        Ok(Box::new(Indexed::new(chunks)))
    }
}

/// The rows of one group; `None` for the transaction's own.
#[derive(Clone)]
struct InGroup {
    txn: Arc<Txn>,
    stop: Arc<Stop>,
    group: Option<u64>,
}

/// Reads the row under `key` into `row`, in the transaction's own group or the one given; false if
/// there is none.
fn read(
    (txn, stop, group): (&Txn, &Stop, Option<u64>),
    view: View,
    key: &[u8],
    row: &mut Vec<u8>,
) -> Result<bool> {
    let found = |found: Option<&[u8]>| {
        row.clear();
        row.extend_from_slice(found.unwrap_or_default());
        found.is_some()
    };
    match group {
        None => settle(stop, txn.read(view, key, found)),
        Some(g) => settle(stop, async {
            txn.at(g).await?.read(view, key, found).await
        }),
    }
}

impl InGroup {
    /// [`Txn::cuts`]; none for a group that is not the transaction's own.
    fn cuts(&self, lo: Bound<&[u8]>, hi: Bound<&[u8]>) -> Result<Vec<Vec<u8>>> {
        settle(&self.stop, async {
            Ok(match self.group {
                None => self.txn.cuts(lo, hi).await,
                Some(g) => self.txn.at(g).await?.cuts(lo, hi).await,
            })
        })
    }

    fn scan(
        &self,
        view: View,
        lo: Bound<&[u8]>,
        hi: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<()> {
        match self.group {
            None => settle(&self.stop, self.txn.scan(view, lo, hi, chunk)),
            Some(g) => settle(&self.stop, async {
                self.txn.at(g).await?.scan(view, lo, hi, chunk).await
            }),
        }
    }
}

/// A scan of the store, a chunk at a time.
struct Chunks {
    rows: InGroup,
    view: View,
    lo: Bound<Vec<u8>>,
    hi: Bound<Vec<u8>>,
    chunk: Chunk,
    next: usize,
    begun: bool,
    /// What the chunk and the one asked for ahead take of the statement's memory, in a database
    /// spread over groups. Elsewhere there is one chunk of a fixed size for each table.
    held: Option<Reservation>,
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
            if let Some(held) = &mut self.held
                && held.bytes() < Chunk::BYTES
            {
                held.resize(Chunk::BYTES)?;
            }
            let mut read = || self.rows.scan(self.view, lo, hi, &mut self.chunk);
            // A scan past its first chunk is long.
            if first { read() } else { blocking(read) }?;
            if let Some(held) = &mut self.held {
                held.resize(self.chunk.held())?;
            }
        }
        self.next += 1;
        Ok(Some(self.next - 1))
    }

    /// Holds no page of the cache until the next row is asked for, which may be long.
    fn rest(&mut self) {
        self.chunk.pause();
    }

    /// Ends the scan with the chunk held and gives the rest of it in parts, each a scan of its
    /// own; none if it is short.
    fn split(&mut self) -> Result<Vec<Chunks>> {
        let Some(last) = self.chunk.last().map(<[u8]>::to_vec) else {
            return Ok(Vec::new());
        };
        let hi = self.hi.as_ref().map(Vec::as_slice);
        let cuts = blocking(|| self.rows.cuts(Bound::Excluded(&last), hi))?;
        if cuts.is_empty() {
            return Ok(Vec::new());
        }
        self.chunk.end();
        let mut lo = last;
        let ends = cuts.into_iter().map(Bound::Included);
        let parts = ends.chain([self.hi.clone()]);
        Ok(parts
            .map(|hi| {
                let next = match &hi {
                    Bound::Included(end) | Bound::Excluded(end) => end.clone(),
                    Bound::Unbounded => Vec::new(),
                };
                Chunks {
                    rows: self.rows.clone(),
                    view: self.view,
                    lo: Bound::Excluded(std::mem::replace(&mut lo, next)),
                    hi,
                    chunk: Chunk::whole(),
                    next: 0,
                    begun: false,
                    held: self.held.as_ref().map(Reservation::another),
                }
            })
            .collect())
    }
}

type Cursor = Box<dyn RowCursor + Send>;

/// Every row of a table, or a range of its primary key.
struct Rows(Chunks);

impl RowCursor for Rows {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        Ok(self.0.advance()?.map(|i| self.0.chunk.row(i).1))
    }

    /// Not while others wait for the store: its chunks are a few rows then, and a batch is made
    /// of several.
    fn lends(&self) -> bool {
        !self.0.chunk.is_short()
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        if max == 0 {
            return Ok(());
        }
        if let Some(first) = self.0.advance()? {
            // The rest of the chunk as well.
            let end = self.0.chunk.len().min(first.saturating_add(max));
            self.0.next = end;
            self.0.chunk.values(first..end, rows);
        }
        Ok(())
    }

    fn rest(&mut self) {
        self.0.rest();
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.0.split()?;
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
        let rows = &self.entries.rows;
        let of = (&*rows.txn, &*rows.stop, rows.group);
        if !read(of, self.entries.view, &self.key, &mut self.row)? {
            return Err(corrupt("an index entry without its row"));
        }
        Ok(Some(&self.row))
    }

    fn rest(&mut self) {
        self.entries.rest();
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.entries.split()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_that_waits_can_be_stopped() {
        let stop = Arc::<Stop>::default();
        let read = async {
            stop.ask(Reason::Timeout);
            std::future::pending().await
        };
        assert_eq!(settle::<()>(&stop, read), Err(Reason::Timeout.error()));
        assert_eq!(settle(&Stop::default(), async { Ok(1) }), Ok(1));
    }
}
