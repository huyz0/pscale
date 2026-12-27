//! The executor's tables: rows of the store as one statement's view sees them.

use std::future::Future;
use std::ops::Bound;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use pscale_catalog::{Database, Dated, Snapshot, Table, key};
use pscale_exec::interrupt::Reason;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{KeyEnd, Matched, Near, RowCursor, Sought, TableSource, ToLock};
use pscale_exec::plan::{Beside, IndexRef, NearRef, Pin, RowLock, TableRef};
use pscale_exec::scalar::search::Configuration;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_search::ranked::{Asked, Counts};
use pscale_sql::plan::program::{BESIDE_ROW, CHANGED_ROW, COPIED_ROWS, MET_ROWS, WRITTEN_ROWS};
use pscale_store::{StoreError, Txn};
use pscale_syscat::{Directory, is_system};
use pscale_txn::View;
use tokio::runtime::Handle;

use crate::ahead::Ahead;
use crate::guc::Look;
use crate::search::Keeper;

mod asked;
mod beside;
mod broad;
mod chunks;
mod divided;
mod found;
mod group;
mod keys;
mod lock;
mod made;
mod matching;
mod near;
mod only;
mod ranked;
mod several;
pub(crate) mod sizes;
mod whole;

use chunks::Chunks;
use found::Found;
use group::{InGroup, read};
use keys::{Gets, Indexed, Keys};
use several::Several;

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
    wait(stop, work)?.map_err(store_error)
}

fn wait<T>(stop: &Stop, work: impl Future<Output = T>) -> Result<T> {
    let mut work = pin!(work);
    match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(r) => Ok(r),
        Poll::Pending => {
            let work = stop.or_stopped(work);
            let r = tokio::task::block_in_place(|| Handle::current().block_on(work));
            r.map_err(Reason::error)
        }
    }
}

pub(crate) fn store_error(e: StoreError) -> ExecError {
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
    /// The catalog there.
    pub(crate) catalog: Arc<Snapshot>,
    /// The one that system tables show, if that is another.
    pub(crate) dated: Option<Arc<Dated>>,
    /// Where that is read.
    pub(crate) data: Arc<Database>,
    /// Whether its tables may be in several groups, and not all in the transaction's own.
    pub(crate) spread: bool,
    /// What the session calls the objects of that catalog.
    pub(crate) directory: Arc<Directory>,
    /// What pays for the rows it holds.
    pub(crate) budget: MemoryBudget,
    /// What [`CHANGED_ROW`] and [`BESIDE_ROW`], [`MET_ROWS`], [`WRITTEN_ROWS`] or [`COPIED_ROWS`] stand for.
    pub(crate) rows: Arc<Written>,
    /// What has the database's search indexes, if anything does.
    pub(crate) keeper: Option<Arc<Keeper>>,
    /// How closely a search index is looked at, at the least.
    pub(crate) look: Look,
    /// How long it waits for a search index at least, even if a scan takes less.
    pub(crate) wait: Duration,
    /// Whether scans by an index that holds all they read look up no rows.
    pub(crate) covered: bool,
    /// Whether what it reads is to be known by row, as the transaction is serializable.
    pub(crate) serializable: bool,
}

impl Reader {
    /// Whether the rows that a search finds may be left unread. A search is disturbed by what others write that it
    /// would find, and not by what is gone: who deletes a row meets only those that read it.
    fn may_leave_rows(&self) -> bool {
        self.covered && !self.serializable
    }

    /// `table` as the catalog has it, unless all are in the transaction's own group.
    fn table_of(&self, table: &TableRef) -> Result<Option<&Table>> {
        if !self.spread {
            return Ok(None);
        }
        let table = u32::try_from(table.id).ok();
        let table = table.and_then(|id| self.catalog.by_id(id));
        let table = table.ok_or_else(|| corrupt("a table that the catalog lacks"))?;
        Ok(Some(table))
    }

    /// The group of `table`, likewise.
    fn group_of(&self, table: &TableRef) -> Result<Option<u64>> {
        Ok(self.table_of(table)?.map(|t| t.group))
    }

    fn rows_of(&self, table: &TableRef) -> Result<InGroup> {
        Ok(InGroup {
            txn: Arc::clone(&self.txn),
            stop: Arc::clone(&self.stop),
            group: self.group_of(table)?,
        })
    }

    fn chunks(
        &self,
        table: &TableRef,
        range: key::KeyRange,
        rest: Option<Several>,
    ) -> Result<Chunks> {
        // Rows on their way from another node, if any may be, or of partitions, of which many may be read at once.
        let is_part = || {
            let t = u32::try_from(table.id).ok();
            t.and_then(|id| self.catalog.by_id(id))
                .is_some_and(|t| t.part.is_some())
        };
        let held = (self.spread || is_part()).then(|| self.budget.reservation());
        Ok(Chunks::new(
            self.rows_of(table)?,
            self.view,
            range,
            held,
            rest,
        ))
    }

    /// The rows that the entries of an index stand for.
    fn indexed(&self, table: &TableRef, entries: Chunks) -> Result<Cursor> {
        let rows = Indexed::new(entries, table.stored_under()?, self.budget.reservation());
        Ok(Box::new(rows.coverable(self.covered)))
    }

    /// The reader of `table` if it is a system table.
    fn system(&self, table: &TableRef) -> Result<Option<pscale_syscat::Reader<'_>>> {
        if !is_system(table.id) {
            return Ok(None);
        }
        let catalog = match &self.dated {
            Some(d) => wait(&self.stop, d.read(&self.data))?.map_err(crate::sequences::failed)?,
            None => &self.catalog,
        };
        Ok(Some(pscale_syscat::Reader {
            catalog,
            directory: &self.directory,
            db: self.db,
            budget: &self.budget,
        }))
    }

    /// What the keys of the entries of `index` of `table` begin with, or of its rows if that is 0.
    fn prefix(&self, table: &TableRef, index: u64) -> Result<Vec<u8>> {
        let mut prefix = Vec::with_capacity(key::PREFIX);
        let index = match (index, table.stored_under()?) {
            (0, heap) => heap,
            // Ids are 32 bits wide in keys.
            (id, _) => id as u32,
        };
        key::begin(&mut prefix, self.db, table.id as u32, index);
        Ok(prefix)
    }
}

impl TableSource for Reader {
    fn part(
        &self,
        table: &TableRef,
        pins: &[Pin],
        indexes: &mut [&mut IndexRef],
    ) -> Result<Option<TableRef>> {
        divided::part(self, table, pins, indexes)
    }

    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        let kept = match u32::try_from(table.id) {
            Ok(BESIDE_ROW) => Some(0..usize::from(!self.rows.is_alone)),
            // Behind the one that they are joined to: `ALTER TABLE` tests many at once.
            Ok(CHANGED_ROW) => Some(1..self.rows.len()),
            Ok(COPIED_ROWS | MET_ROWS | WRITTEN_ROWS) => Some(0..self.rows.len()),
            _ => None,
        };
        if let Some(which) = kept {
            let rows = Arc::clone(&self.rows);
            return Ok(Box::new(Kept { rows, which }));
        }
        if let Some(system) = self.system(table)? {
            return system.scan(table);
        }
        if table.is_divided() {
            return divided::scan(self, table);
        }
        let all = key::all(&self.prefix(table, 0)?);
        let rows = Rows::of(self.chunks(table, all, None)?);
        Ok(self.completed(table, Box::new(rows)))
    }

    fn get(&self, table: &TableRef, values: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        if let Some(system) = self.system(table)? {
            return system.get(table, values, row);
        }
        if table.is_divided() {
            return divided::get(self, table, values, row);
        }
        let mut k = self.prefix(table, 0)?;
        if !key::find(&mut k, values)? {
            return Ok(false);
        }
        let found = if let Some(a) = self.ahead.as_ref().filter(|a| a.key == k) {
            row.clear();
            row.extend_from_slice(a.row.as_deref().unwrap_or_default());
            a.row.is_some()
        } else {
            let of = (&*self.txn, &*self.stop, self.group_of(table)?);
            read(of, self.view, &k, row)?
        };
        if let Some(short) = table.short.as_ref().filter(|s| found && s.is_short(row)) {
            let stored = std::mem::take(row);
            short.complete(&stored, row)?;
        }
        Ok(found)
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        if let Some(system) = self.system(table)? {
            return system.probe(table, keys);
        }
        if table.is_divided() {
            return divided::probe(self, table, index, keys);
        }
        let whole = keys.first().map(Vec::len) == Some(index.columns.len());
        let keys = Keys::new(&self.prefix(table, index.id)?, keys)?;
        if index.id == 0 && whole || keys.left().len() == 0 {
            let found = Found::new(self.rows_of(table)?, self.view, self.budget.reservation());
            return Ok(self.completed(table, Box::new(Gets::new(keys, found))));
        }
        let none = (Bound::Unbounded, Bound::Unbounded);
        let chunks = self.chunks(table, none, Some(Several::new(keys)))?;
        if index.id == 0 {
            return Ok(self.completed(table, Box::new(Rows::of(chunks))));
        }
        Ok(self.completed(table, self.indexed(table, chunks)?))
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        if let Some(system) = self.system(table)? {
            return system.range(table, lo, hi);
        }
        if table.is_divided() {
            return divided::range(self, table, index, (lo, hi));
        }
        let range = key::range(&self.prefix(table, index.id)?, lo, hi)?;
        let chunks = self.chunks(table, range, None)?;
        // The rows themselves are the primary key's index.
        if index.id == 0 {
            return Ok(self.completed(table, Box::new(Rows::of(chunks))));
        }
        Ok(self.completed(table, self.indexed(table, chunks)?))
    }

    fn lock(&self, of: ToLock<'_>, want: usize) -> Result<Vec<pscale_exec::ops::Found>> {
        self.lock_rows(of, want)
    }

    fn locked(&self, lock: &RowLock, key: &[u8], row: &mut Vec<u8>) -> Result<bool> {
        self.locked_row(lock, key, row)
    }

    fn nearest(
        &self,
        table: &TableRef,
        index: &NearRef,
        (query, beside): (&Datum, &[Beside<Vec<Datum>>]),
        rows: usize,
    ) -> Result<Option<Near>> {
        let found = near::nearest(self, (table, index), (query, beside, rows))?;
        let Some((keys, all, held)) = found else {
            return Ok(None);
        };
        let found = Found::known(self.rows_of(table)?, self.view, self.budget.reservation());
        let rows = Gets::new(keys, found).holding(held);
        let rows = self.completed(table, Box::new(rows));
        Ok(Some(Near { rows, all }))
    }

    fn counts(
        &self,
        table: &TableRef,
        index: &NearRef,
        by: (Configuration, &Asked),
    ) -> Result<Option<Counts>> {
        ranked::counts(self, (table, index), by)
    }

    fn matching(
        &self,
        table: &TableRef,
        any: &[Sought<'_>],
        wanted: Option<&[bool]>,
    ) -> Result<Option<Matched>> {
        let Some((found, of)) = matching::matching(self, table, any, wanted)? else {
            return Ok(None);
        };
        let (keys, exact, held) = match found {
            matching::Rows::Keys(keys, exact, held) => (keys, exact, held),
            matching::Rows::Made(made) => {
                return Ok(Some(Matched {
                    count: made.count(),
                    rows: made,
                    of,
                    exact: true,
                    alone: true,
                }));
            }
        };
        let count = keys.left().len();
        let found = Found::known(self.rows_of(table)?, self.view, self.budget.reservation());
        let mut rows = Gets::new(keys, found)
            .holding(held)
            .sure(exact && self.may_leave_rows());
        let alone = wanted.is_some_and(|wanted| rows.knows(table, wanted));
        Ok(Some(Matched {
            rows: self.completed(table, Box::new(rows)),
            count,
            of,
            exact,
            alone,
        }))
    }
}

type Cursor = Box<dyn RowCursor + Send>;

fn slice(b: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    b.as_ref().map(Vec::as_slice)
}

/// Every row of a table, or a range of its primary key.
struct Rows(Chunks);

impl Rows {
    fn of(chunks: Chunks) -> Self {
        Rows(chunks.keyless())
    }
}

impl RowCursor for Rows {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        Ok(self.0.advance()?.map(|i| self.0.chunk.row(i).1))
    }

    fn lends(&self) -> bool {
        self.0.lends()
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        self.0.lend(max, rows)
    }

    fn rest(&mut self) {
        self.0.pause();
    }

    fn turn(&mut self) -> Result<()> {
        self.0.turn();
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.0.expect(rows);
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.0.split()?;
        Ok(parts
            .into_iter()
            .map(|c| Box::new(Rows::of(c)) as Cursor)
            .collect())
    }
}

/// Rows in memory.
struct Kept {
    rows: Arc<Written>,
    which: std::ops::Range<usize>,
}

impl RowCursor for Kept {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let next = self.which.next().and_then(|i| self.rows.get(i));
        Ok(next.map(Vec::as_slice))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod waits {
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
