//! What the rows of a statement ask of the store, gathered before it is asked.

use std::ops::Range;

use pscale_exec::batch::{Batch, Column};
use pscale_exec::ops::Run;
use pscale_exec::row::decode_into;
use pscale_exec::types::{Datum, Field};
use pscale_txn::{RowOp, RowOps};

use super::Target;
use crate::error::{Failure, Result};
use crate::foreign::{Gone, Refs};

/// A list this large is run before more rows are added.
pub(super) const LIST_BYTES: usize = 256 << 10;

/// A list with more room than this is not kept for the session's next statement.
const KEPT_BYTES: usize = 8 << 10;

/// Where a row is read again if it cannot go the common way.
pub(crate) enum Source<'a> {
    /// The batch that it is in, and the run that gave it.
    Batch(&'a Batch, &'a mut Run),
    /// The first of its operations, which inserts it.
    Stored,
}

impl Source<'_> {
    /// Its batch and its run, for what `COPY` never asks.
    pub(super) fn batch(&mut self) -> (&Batch, &mut Run) {
        match self {
            Source::Batch(batch, run) => (batch, run),
            Source::Stored => unreachable!("COPY has no ON CONFLICT and changes no row"),
        }
    }
}

/// What rows ask of the store.
#[derive(Default)]
pub(crate) struct List {
    pub(super) ops: RowOps,
    pub(super) rows: Vec<Row>,
    /// Bytes of what `rows` keep for `RETURNING` or have met.
    kept: usize,
    /// Room for the keys and values of one row.
    pub(super) key: Vec<u8>,
    pub(super) to: Vec<u8>,
    pub(super) value: Vec<u8>,
    pub(super) entries: [(Vec<u8>, Vec<u8>); 2],
    /// What the rows refer to.
    pub(super) refs: Refs,
}

/// One row of a [`List`].
pub(super) struct Row {
    /// Its place in the batch.
    pub(super) at: usize,
    /// Its operations.
    pub(super) ops: Range<usize>,
    /// Why it fails once those are done.
    pub(super) failure: Option<Failure>,
    /// What it met, if it is not to be inserted unless that has changed: the row in its way.
    pub(super) met: Option<Vec<u8>>,
    /// What `RETURNING` reads.
    pub(super) kept: Option<Vec<u8>>,
    /// Its place in [`super::seen::Seen`], if the write is joined.
    pub(super) seen: Option<u32>,
    /// Which of [`List::refs`] are its own.
    pub(super) refs: Range<usize>,
    /// What others may have referred to.
    pub(super) gone: Option<Gone>,
}

impl Row {
    /// The one at `at` in its batch, with no operations yet but those that come from `ops` on.
    pub(super) fn at(at: usize, ops: usize, refs: usize) -> Row {
        Row {
            at,
            ops: ops..ops,
            failure: None,
            met: None,
            kept: None,
            seen: None,
            refs: refs..refs,
            gone: None,
        }
    }
}

impl List {
    pub(super) fn push(&mut self, row: Row) {
        let kept = [&row.kept, &row.met].map(|v| v.as_ref().map_or(0, Vec::len));
        self.kept += kept[0] + kept[1];
        self.kept += row.gone.as_ref().map_or(0, Gone::bytes);
        self.rows.push(row);
    }

    /// Whether it is to run before more rows are added.
    pub(crate) fn is_full(&self) -> bool {
        self.ops.bytes() + self.refs.bytes() + self.kept >= LIST_BYTES
    }

    pub(super) fn clear(&mut self) {
        self.ops.clear();
        self.rows.clear();
        self.refs.clear();
        self.kept = 0;
    }

    /// After a statement, done or failed: ready for the next one, without the room that this one
    /// took if it was much.
    pub(crate) fn finish(&mut self) {
        self.clear();
        if self.capacity() > KEPT_BYTES {
            *self = List::default();
        }
    }

    fn capacity(&self) -> usize {
        let row = [&self.key, &self.to, &self.value].map(Vec::capacity);
        let entries = self.entries.iter().map(|e| e.0.capacity() + e.1.capacity());
        let rows = self.rows.capacity() * size_of::<Row>();
        self.ops.capacity()
            + self.refs.capacity()
            + rows
            + row.iter().sum::<usize>()
            + entries.sum::<usize>()
    }
}

impl Target<'_> {
    /// `row`, one of `source`.
    pub(super) fn row(&self, source: &Source<'_>, row: &Row, ops: &RowOps) -> Result<Vec<Datum>> {
        match (source, ops.get(row.ops.start)) {
            (Source::Batch(batch, _), _) => Ok(batch.row(row.at)),
            (Source::Stored, RowOp::Insert(_, value)) => decoded(value, &self.root.rows.columns),
            (Source::Stored, op) => unreachable!("{op:?} inserts no row"),
        }
    }
}

/// The values of an encoded row of `columns`.
pub(super) fn decoded(value: &[u8], columns: &[Field]) -> Result<Vec<Datum>> {
    let empty = columns.iter().map(|c| Column::with_capacity(c.ty, 1));
    let mut row = empty.collect::<std::result::Result<Vec<_>, _>>()?;
    decode_into(value, columns, &vec![true; columns.len()], &mut row)?;
    Ok(Batch::new(row, 1).row(0))
}

/// An update's source row as the old row and the new one.
pub(super) fn split(
    mut row: Vec<Datum>,
    width: usize,
    columns: &[usize],
) -> (Vec<Datum>, Vec<Datum>) {
    let values = row.split_off(width);
    let mut new = row.clone();
    for (c, v) in columns.iter().zip(values) {
        new[*c] = v;
    }
    (row, new)
}

#[cfg(test)]
mod tests {
    use pscale_txn::RowOp;

    use super::*;

    fn row(kept: usize) -> Row {
        Row {
            at: 0,
            ops: 0..1,
            failure: None,
            met: None,
            kept: Some(vec![0; kept]),
            seen: None,
            refs: 0..0,
            gone: None,
        }
    }

    #[test]
    fn what_a_statement_took_is_given_back_and_a_little_is_kept() {
        let mut list = List::default();
        list.ops.push(RowOp::Put(b"key", b"value"));
        list.push(row(10));
        let small = list.capacity();
        assert!(small > 0 && !list.ops.is_empty());
        list.finish();
        assert!(list.ops.is_empty() && list.rows.is_empty() && list.kept == 0);
        assert_eq!(list.capacity(), small, "kept for the next one");
        type Room = fn(&mut List) -> &mut Vec<u8>;
        let rooms: [Room; 5] = [
            |l| &mut l.key,
            |l| &mut l.to,
            |l| &mut l.value,
            |l| &mut l.entries[0].0,
            |l| &mut l.entries[1].1,
        ];
        for room in rooms {
            room(&mut list).resize(1 << 20, 0);
            list.finish();
            assert_eq!((room(&mut list).capacity(), list.capacity()), (0, 0));
        }
        list.ops.push(RowOp::Delete(&[0; 1 << 20]));
        assert!(list.ops.capacity() >= 1 << 20);
        list.finish();
        assert_eq!((list.ops.capacity(), list.capacity()), (0, 0));
        (0..1_000).for_each(|_| list.push(row(0)));
        list.finish();
        assert_eq!((list.rows.capacity(), list.capacity()), (0, 0));
    }

    #[test]
    fn a_list_is_full_by_what_it_asks_and_what_it_keeps() {
        let mut list = List::default();
        list.push(row(LIST_BYTES - 10));
        assert!(!list.is_full());
        list.ops.push(RowOp::Delete(&[0; 10]));
        assert!(list.is_full());
        list.clear();
        assert!(!list.is_full());
        list.push(row(LIST_BYTES));
        assert!(list.is_full());
        list.clear();
        list.ops.push(RowOp::Delete(&[0; LIST_BYTES]));
        assert!(list.is_full());
    }
}
