//! What the storage layer gives an executor: rows of tables.

use std::sync::Arc;

use pscale_text::ranking::{Asked, Counts};

use crate::batch::{Batch, Column};
use crate::error::{ExecError, Result};
use crate::plan::code::Constants;
use crate::plan::{Beside, IndexRef, NearRef, PhysicalPlan, RowLock, TableRef, WordsRef};
use crate::scalar::search::Configuration;
use crate::types::Datum;

/// A cursor over a table's row values, in key order.
pub trait RowCursor {
    /// The next row value, or `None` at the end.
    fn next_row(&mut self) -> Result<Option<&[u8]>>;

    /// Lets go of what others may need while no row is asked for, maybe for long: a suspended
    /// portal's. It goes on after the last row it gave.
    fn rest(&mut self) {}

    /// Gives the rows from the last to the first; asked before the first row.
    fn turn(&mut self) -> Result<()> {
        Err(ExecError::unsupported("a scan backwards"))
    }

    /// The rows have to come in the order of `index` of `table`, as those of one range of it do anyway;
    /// asked before anything else, of a cursor over what that index finds.
    fn keep_order(&mut self, _table: &TableRef, _index: &IndexRef) -> Result<()> {
        Ok(())
    }

    /// The reader will likely stop after `rows` rows; asked before the first.
    fn expect(&mut self, _rows: usize) {}

    /// Whether to read the whole table costs less than to look up the rows that this cursor finds by
    /// an index, as they are many; asked before the first row, which it may still give then.
    fn is_broad(&mut self) -> Result<bool> {
        Ok(false)
    }

    /// Whether it gives more than `rows` rows, if it can tell without looking them up, else false; asked
    /// before the first row, of a cursor that is not asked for [`RowCursor::covers`].
    fn has_more(&mut self, _rows: usize) -> Result<bool> {
        Ok(false)
    }

    /// Whether it gives its rows without looking them up, by `index` of `table` alone, as the reader reads
    /// no columns but the `wanted` ones, a flag each: all others are null then. Asked before the first
    /// row, of a cursor over what that index finds.
    fn covers(&mut self, _table: &TableRef, _index: &IndexRef, _wanted: &[bool]) -> bool {
        false
    }

    /// Whether it gives its rows without looking them up, by their keys, as the reader reads no columns but
    /// the `wanted` ones, a flag each: all others are null then. Asked before the first row, of a cursor
    /// over a table.
    fn knows(&mut self, _table: &TableRef, _wanted: &[bool]) -> bool {
        false
    }

    /// Whether [`RowCursor::rows`] gives many rows at once from where they lie; asked before each
    /// batch.
    fn lends(&self) -> bool {
        false
    }

    /// Adds some of the next rows to `rows`, at most `max` and none only at the end. They stay
    /// where they are until the cursor is asked for more; how many bytes that keeps from others is
    /// the cursor's to bound.
    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        if max > 0 {
            rows.extend(self.next_row()?);
        }
        Ok(())
    }

    /// Ends this cursor soon after the last row it gave and returns cursors
    /// over the rows after that, in order, which other threads may read at
    /// the same time. Empty, and nothing changes, if they are few or cannot
    /// be read so.
    fn split(&mut self) -> Result<Vec<Box<dyn RowCursor + Send>>> {
        Ok(Vec::new())
    }
}

/// One end of a key range: values for a prefix of the index's columns, of
/// the columns' types and none null, and whether keys that begin with them
/// are in the range.
#[derive(Clone, Copy, Debug)]
pub struct KeyEnd<'a> {
    /// The prefix.
    pub values: &'a [Datum],
    /// Whether keys equal to the prefix are in the range.
    pub inclusive: bool,
}

/// Rows that an index says are near.
pub struct Near {
    /// They, in key order, each once.
    pub rows: Box<dyn RowCursor + Send>,
    /// Whether these are all that the index can give, however many are asked for.
    pub all: bool,
}

/// What an index over words is asked for.
pub struct Sought<'a> {
    /// The index.
    pub index: &'a WordsRef,
    /// The rows that each of these finds, a `tsquery` that is not null.
    pub queries: Vec<Datum>,
    /// And for which all of these hold.
    pub beside: Vec<Beside<Vec<Datum>>>,
}

/// Rows that indexes over words found.
pub struct Matched {
    /// They, each once, and in key order unless they are given alone.
    pub rows: Box<dyn RowCursor + Send>,
    /// How many they are, or were when the index was asked.
    pub count: usize,
    /// How many the table has, about.
    pub of: usize,
    /// Whether they are those that the queries find, and no others.
    pub exact: bool,
    /// Whether the index gives what is read of them, so that none is looked up.
    pub alone: bool,
}

/// Rows of a table to lock: those whose primary keys are in some rows of a batch.
#[derive(Clone, Copy)]
pub struct ToLock<'a> {
    /// The table and how to lock them.
    pub lock: &'a RowLock,
    /// The batch's columns, among which the lock's `key` is.
    pub columns: &'a [Column],
    /// The rows of the batch, none with a null in the key.
    pub rows: &'a [u32],
}

/// A row that was to be locked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// It is locked, and as the query's snapshot has it.
    Same,
    /// It is locked, and not as that has it: it is under this key now, for
    /// [`TableSource::locked`].
    Changed(Vec<u8>),
    /// It is not locked: deleted since, written by this very statement, or passed over.
    Gone,
}

/// Batches that come from another place.
pub trait Rows: Send {
    /// Fills `out` with the next batch and returns true, or returns false after the last.
    fn next(&mut self, out: &mut Batch) -> Result<bool>;
}

/// The rows of a plan ([`PhysicalPlan::Gather`]) by the places where they are made.
pub struct Pieces {
    /// What has the rows that are at hand and no others, if some are.
    pub here: Option<Arc<dyn TableSource + Send + Sync>>,
    /// Those that others make, who have all begun.
    pub there: Vec<Box<dyn Rows>>,
}

/// Where scans read rows: the storage layer's view of each table at the
/// query's snapshot. A cursor owns what it reads, so a query suspended
/// between batches borrows nothing.
pub trait TableSource {
    /// A cursor over every row of `table`.
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>>;

    /// The row of `table` whose whole primary key is `key` (no value null),
    /// written over `row`; false if there is none.
    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool>;

    /// The partition of the [divided](TableRef::is_divided) `table` that has every row that the reader
    /// wants, if `held` tells: the one value that each of these columns has in all of them, computed only when it is asked for and if each has one. `indexes` are its own then. It is read as any table is.
    fn part(
        &self,
        table: &TableRef,
        held: &dyn Fn(&[usize]) -> Option<Vec<Datum>>,
        indexes: &mut [&mut IndexRef],
    ) -> Result<Option<TableRef>> {
        let _ = (table, held, indexes);
        Ok(None)
    }

    /// The places that make the rows of `plan`, each of its own; `with` gives what the plan has instead of
    /// constants. None if all is read here.
    fn pieces(&self, plan: &PhysicalPlan, with: &dyn Constants) -> Result<Option<Pieces>> {
        let _ = (plan, with);
        Ok(None)
    }

    /// A cursor over the rows of `table` between `lo` and `hi` of `index`,
    /// in the index's order. A row with a null in one of the columns an end
    /// gives a value for is in no range, as `NULL < x` is not true. The last
    /// value of an exclusive `hi` may be null: the rows before the nulls.
    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>>;

    /// A cursor over the rows of `table` whose first columns of `index` equal
    /// one of `keys` (no value null, all of one length), each row once and in
    /// the index's order, whatever the order and the repeats of `keys`.
    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        let _ = (table, index, keys);
        Err(ExecError::unsupported("a scan by several keys"))
    }

    /// The `rows` rows of `table` that `index` says are nearest to `query` (not null) of those for
    /// which all of `beside` hold, and maybe of others, or as many as it can give. None if it does not
    /// serve now, has fewer rows and knows nothing of the others, or would find so many that to scan the
    /// table costs less.
    fn nearest(
        &self,
        table: &TableRef,
        index: &NearRef,
        (query, beside): (&Datum, &[Beside<Vec<Datum>>]),
        rows: usize,
    ) -> Result<Option<Near>> {
        let _ = (table, index, query, beside, rows);
        Ok(None)
    }

    /// What the texts of `table` that `index` has are, read by the configuration given, and how many have
    /// each of the words. None if the index does not serve now.
    fn counts(
        &self,
        table: &TableRef,
        index: &NearRef,
        (by, asked): (Configuration, &Asked),
    ) -> Result<Option<Counts>> {
        let _ = (table, index, by, asked);
        Ok(None)
    }

    /// The rows of `table` that one of `any` may be after, all that are what it is after among them. If no
    /// others are, the reader reads no columns but those of `wanted`, a flag each, if that is given: the
    /// others may be null then, and the rows in any order. None if an index does not serve now, or would
    /// find so many that to scan the table costs less.
    fn matching(
        &self,
        table: &TableRef,
        any: &[Sought<'_>],
        wanted: Option<&[bool]>,
    ) -> Result<Option<Matched>> {
        let _ = (table, any, wanted);
        Ok(None)
    }

    /// Locks the rows `of`, in order, until `want` of them are locked, and says of each that it came
    /// to how it is.
    fn lock(&self, of: ToLock<'_>, want: usize) -> Result<Vec<Found>> {
        let _ = (of, want);
        Err(ExecError::unsupported("a lock of rows"))
    }

    /// Writes the row over `row` that [`TableSource::lock`] locked and found changed, `key` as it said:
    /// false if there is none any more.
    fn locked(&self, lock: &RowLock, key: &[u8], row: &mut Vec<u8>) -> Result<bool> {
        let _ = (lock, key, row);
        Err(ExecError::unsupported("a lock of rows"))
    }
}
