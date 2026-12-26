//! Indexes that are dropped while SERIALIZABLE transactions may have read them. What one read of an
//! index says which writes it missed, and later writes of the table no longer meet it: its SIREAD
//! locks go to the table's rows, as Postgres's `TransferPredicateLocksToHeapRelation` has it.

use std::collections::BTreeSet;
use std::ops::Bound;

use pscale_clock::Timestamp;

use super::{OverBudget, Ssi};
use crate::TxnId;

/// A dropped index, for as long as a statement planned before may still read it.
#[derive(Debug)]
pub(crate) struct Dropped {
    /// What the keys of its entries begin with, and those of its table's rows.
    index: Box<[u8]>,
    rows: Box<[u8]>,
    pub(crate) by: TxnId,
    /// How many writes `by` had made.
    after: usize,
    /// When that committed.
    pub(crate) at: Option<Timestamp>,
}

impl Ssi {
    /// `by` drops the index whose keys begin with `index`: who read of it has read all of the rows.
    pub(crate) fn drop_index(
        &mut self,
        (by, after): (TxnId, usize),
        index: &[u8],
        rows: &[u8],
    ) -> Result<(), OverBudget> {
        if index == rows {
            // They are where they were.
            return Ok(());
        }
        for id in self.readers_under(index) {
            self.read_rows(id, rows)?;
        }
        self.dropped.push(Dropped {
            index: index.into(),
            rows: rows.into(),
            by,
            after,
            at: None,
        });
        Ok(())
    }

    /// Who has read of the keys that begin with `prefix`, those of an index or of a table's rows.
    pub(crate) fn readers_under(&self, prefix: &[u8]) -> BTreeSet<TxnId> {
        let from = (Bound::Included(prefix), Bound::Unbounded);
        let points = self.points.range::<[u8], _>(from);
        let points = points.take_while(|(k, _)| k.starts_with(prefix));
        let mut readers: BTreeSet<TxnId> = points.flat_map(|(_, ids)| ids).copied().collect();
        for r in &self.ranges {
            // A scan is of one index.
            if matches!(&r.start, Bound::Included(k) | Bound::Excluded(k) if k.starts_with(prefix))
            {
                readers.insert(r.id);
            }
        }
        readers
    }

    /// The dropped index that `key` is of, if one is.
    #[inline]
    pub(crate) fn dropped(&self, key: &[u8]) -> Option<&Dropped> {
        self.dropped.iter().find(|d| key.starts_with(&d.index))
    }

    /// Has `id`, which read `key` of an index whose drop is not committed yet, read all of the rows.
    pub(crate) fn read_dropped(&mut self, id: TxnId, key: &[u8]) -> Result<(), OverBudget> {
        let Some(mut of) = self.dropped(key) else {
            return Ok(());
        };
        // The rows may have been stored anew since.
        while let Some(later) = self.dropped(&of.rows) {
            of = later;
        }
        let rows = of.rows.clone();
        self.read_rows(id, &rows)
    }

    /// A SIREAD lock on every key that begins with `rows`, once for each transaction.
    fn read_rows(&mut self, id: TxnId, rows: &[u8]) -> Result<(), OverBudget> {
        let end = past(rows);
        let has = |r: &super::Range| {
            r.id == id
                && r.sought.is_none()
                && matches!(&r.start, Bound::Included(k) if **k == *rows)
                && matches!(&r.end, Bound::Excluded(k) if **k == *end)
        };
        if self.ranges.iter().any(has) {
            return Ok(());
        }
        self.read_range(id, Bound::Included(rows), Bound::Excluded(&end), None)
    }

    /// `by` undid all but its first `writes`.
    pub(crate) fn undo_drops(&mut self, by: TxnId, writes: usize) {
        self.dropped.retain(|d| d.by != by || d.after <= writes);
    }

    /// `by` ended: its drops stand from `at` on, or are undone.
    pub(super) fn end_drops(&mut self, by: TxnId, at: Option<Timestamp>) {
        if self.dropped.is_empty() {
            return;
        }
        match at {
            None => self.dropped.retain(|d| d.by != by || d.at.is_some()),
            Some(_) => {
                let own = self.dropped.iter_mut().filter(|d| d.by == by);
                own.for_each(|d| d.at = at);
            }
        }
    }

    /// Forgets the drops that every open transaction sees.
    pub(super) fn forget_drops(&mut self, oldest_open: Option<Timestamp>) {
        let matters = |at| oldest_open.is_some_and(|s| at > s);
        self.dropped.retain(|d| d.at.is_none_or(matters));
    }
}

/// The first key after all that begin with `prefix`.
fn past(prefix: &[u8]) -> Vec<u8> {
    let mut end = prefix.to_vec();
    while end.last() == Some(&u8::MAX) {
        end.pop();
    }
    *end.last_mut().expect("a table's number is not all ones") += 1;
    end
}
