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
use pscale_exec::ops::{KeyEnd, Matched, Near, Pieces, RowCursor, Sought, TableSource, ToLock};
use pscale_exec::plan::code::Constants;
use pscale_exec::plan::{Beside, IndexRef, NearRef, PhysicalPlan, RowLock, TableRef};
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
use crate::fragments::How;
use crate::guc::Look;
use crate::search::Keeper;

mod asked;
mod beside;
mod broad;
mod chunks;
mod cursors;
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
use cursors::{Kept, Nothing, Rows};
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
pub(crate) fn settle<T>(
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

pub(crate) fn corrupt(what: &str) -> ExecError {
    ExecError::new(SqlState::DataCorrupted, what)
}

/// What a statement reads system tables by.
#[derive(Clone)]
pub(crate) struct System {
    /// The catalog that they show, if that is another than the statement's.
    pub(crate) dated: Option<Arc<Dated>>,
    /// Where that is read.
    pub(crate) data: Arc<Database>,
    /// What the session calls the objects of that catalog.
    pub(crate) directory: Arc<Directory>,
}

/// A statement's tables.
#[derive(Clone)]
pub(crate) struct Reader {
    pub(crate) txn: Arc<Txn>,
    pub(crate) stop: Arc<Stop>,
    pub(crate) view: View,
    /// A row at that view that is here already.
    pub(crate) ahead: Option<Arc<Ahead>>,
    pub(crate) db: u64,
    /// The catalog there.
    pub(crate) catalog: Arc<Snapshot>,
    /// What system tables are read by: a fragment of another node's statement reads none.
    pub(crate) system: Option<System>,
    /// Whether its tables may be in several groups, and not all in the transaction's own.
    pub(crate) spread: bool,
    /// Of partitions it reads those alone that are in these groups; if there are none, those that the catalog
    /// has.
    pub(crate) only: Option<Arc<[u64]>>,
    pub(crate) how: How,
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
}

impl Reader {
    /// Whether the rows that a search finds may be left unread. A search is disturbed by what others write that it
    /// would find, and not by what is gone: who deletes a row meets only those that read it.
    fn may_leave_rows(&self) -> bool {
        self.how.covered && !self.how.serializable
    }

    /// `table` as the catalog has it, unless all are in the transaction's own group.
    fn table_of(&self, table: &TableRef) -> Result<Option<&Table>> {
        if !self.spread {
            return Ok(None);
        }
        self.known(table).map(Some)
    }

    /// `table` as the catalog has it.
    fn known(&self, table: &TableRef) -> Result<&Table> {
        let id = u32::try_from(table.id).ok();
        let known = id.and_then(|id| self.catalog.by_id(id));
        known.map_or_else(
            || Err(corrupt("a table that the catalog lacks")),
            |t| Ok(&**t),
        )
    }

    /// `table` with where its rows lie and what they lack, which a plan leaves to the catalog.
    fn here<'t>(&'t self, table: &'t TableRef) -> Result<&'t TableRef> {
        match table.heap {
            TableRef::BY_ID => Ok(&self.known(table)?.rows),
            _ => Ok(table),
        }
    }

    /// The number that the search service has index `id` of `table` under.
    fn search_of(&self, table: &TableRef, id: u64) -> Result<u64> {
        let all = &self.known(table)?.searches;
        let index = all.iter().find(|i| u64::from(i.id) == id);
        let index = index.ok_or_else(|| corrupt("an index that the catalog lacks"))?;
        Ok(index.stored_under().into())
    }

    /// The group of `table`, likewise.
    fn group_of(&self, table: &TableRef) -> Result<Option<u64>> {
        let near = self.only.as_ref().and_then(|only| only.first());
        let table = self.table_of(table)?;
        Ok(table.map(|t| near.map_or(t.group, |g| t.group_near(*g))))
    }

    /// The same that reads the partitions in `groups` alone, and of tables with copies the one in the first.
    pub(crate) fn only(&self, groups: Vec<u64>) -> Reader {
        Reader {
            only: Some(groups.into()),
            ..self.clone()
        }
    }

    /// Whether table `id` is a partition that another node reads.
    fn is_elsewhere(&self, id: u64) -> bool {
        let Some(only) = &self.only else {
            return false;
        };
        let table = u32::try_from(id).ok();
        match table.and_then(|id| self.catalog.by_id(id)) {
            Some(t) => t.part.is_some() && !only.is_empty() && !only.contains(&t.group),
            None => true,
        }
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
        Ok(Box::new(rows.coverable(self.how.covered)))
    }

    /// The reader of `table` if it is a system table.
    fn system(&self, table: &TableRef) -> Result<Option<pscale_syscat::Reader<'_>>> {
        if !is_system(table.id) {
            return Ok(None);
        }
        let Some(system) = &self.system else {
            return Err(corrupt("a fragment of a plan that reads a system table"));
        };
        let catalog = match &system.dated {
            Some(d) => wait(&self.stop, d.read(&system.data))?.map_err(crate::sequences::failed)?,
            None => &self.catalog,
        };
        Ok(Some(pscale_syscat::Reader {
            catalog,
            directory: &system.directory,
            db: self.db,
            budget: &self.budget,
        }))
    }

    /// What the keys of the entries of `index` of `table` begin with, or of its rows if that is 0.
    fn prefix(&self, table: &TableRef, index: u64) -> Result<Vec<u8>> {
        let mut prefix = Vec::with_capacity(key::PREFIX);
        let index = match (index, table.stored_under()?) {
            (0, heap) => heap,
            (id, _) => {
                let all = &self.known(table)?.indexes;
                let index = all.iter().find(|i| u64::from(i.id) == id);
                let index = index.ok_or_else(|| corrupt("an index that the catalog lacks"))?;
                index.stored_under()
            }
        };
        key::begin(&mut prefix, self.db, table.id as u32, index);
        Ok(prefix)
    }
}

impl TableSource for Reader {
    fn pieces(&self, plan: &PhysicalPlan, with: &dyn Constants) -> Result<Option<Pieces>> {
        crate::fragments::pieces(self, plan, with)
    }

    fn part(
        &self,
        table: &TableRef,
        held: &dyn Fn(&[usize]) -> Option<Vec<Datum>>,
        indexes: &mut [&mut IndexRef],
    ) -> Result<Option<TableRef>> {
        divided::part(self, table, held, indexes)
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
        if self.is_elsewhere(table.id) {
            return Ok(Box::new(Nothing));
        }
        let table = self.here(table)?;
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
        if self.is_elsewhere(table.id) {
            return Ok(false);
        }
        let table = self.here(table)?;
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
        if self.is_elsewhere(table.id) {
            return Ok(Box::new(Nothing));
        }
        let table = self.here(table)?;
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
        if self.is_elsewhere(table.id) {
            return Ok(Box::new(Nothing));
        }
        let table = self.here(table)?;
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
        let table = self.here(table)?;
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
        let table = self.here(table)?;
        ranked::counts(self, (table, index), by)
    }

    fn matching(
        &self,
        table: &TableRef,
        any: &[Sought<'_>],
        wanted: Option<&[bool]>,
    ) -> Result<Option<Matched>> {
        let table = self.here(table)?;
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

#[cfg(test)]
pub(crate) mod tests;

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
