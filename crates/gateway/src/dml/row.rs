//! What a row that is written asks of the store.

use pscale_exec::types::Datum;
use pscale_sql::IndexDef;
use pscale_txn::{LockMode, RowOp};

use super::Target;
use super::list::List;
use crate::error::Result;
use crate::foreign::{Gone, is_alike};

impl Target<'_> {
    /// Inserts `row`, which has its row id.
    pub(super) fn insert(&self, list: &mut List, row: &[Datum], broken: &Datum) -> Result<()> {
        self.check(row, broken)?;
        self.check_share(row)?;
        self.value(row, &mut list.value)?;
        self.key(row, &mut list.to)?;
        if self.write.conflict.is_none() {
            list.ops.push(RowOp::Insert(&list.to, &list.value));
            return self.index(list, None, Some(row), |_| true);
        }
        // The keys that another row may have come before all that would have to be undone.
        let first = |i: &IndexDef| self.arbitrates(i, row);
        if self.is_arbiter(&list.to) {
            list.ops.push(RowOp::Insert(&list.to, &list.value));
            self.index(list, None, Some(row), first)?;
        } else {
            self.index(list, None, Some(row), first)?;
            list.ops.push(RowOp::Insert(&list.to, &list.value));
        }
        self.index(list, None, Some(row), |i| !first(i))
    }

    /// Makes `old`, locked in `mode` under `list.key`, `new`.
    pub(super) fn update(
        &self,
        list: &mut List,
        (old, new): (&[Datum], &[Datum]),
        mode: LockMode,
    ) -> Result<()> {
        self.value(new, &mut list.value)?;
        self.key(new, &mut list.to)?;
        let (key, to) = (&list.key[..], &list.to[..]);
        if to == key {
            list.ops.push(RowOp::Put(key, &list.value));
            if mode == LockMode::Update {
                list.ops.push(RowOp::Moved(key, key));
            }
        } else {
            list.ops.push(RowOp::Insert(to, &list.value));
            list.ops.push(RowOp::Delete(key));
            list.ops.push(RowOp::Moved(key, to));
        }
        self.index(list, Some(old), Some(new), |_| true)
    }

    /// `ExecCrossPartitionUpdate`: takes `old`, locked under `list.key`, out of its partition and puts it as
    /// `new` in that of the leaf `to`, which the row at hand is of from then on.
    pub(super) fn take_over(
        &mut self,
        list: &mut List,
        (old, new): (&[Datum], &[Datum]),
        to: usize,
    ) -> Result<()> {
        list.ops.push(RowOp::Delete(&list.key));
        // Who comes for it is told that it is elsewhere, and does not follow it.
        list.ops.push(RowOp::Moved(&list.key, b""));
        self.index(list, Some(old), None, |_| true)?;
        self.on = to;
        self.value(new, &mut list.value)?;
        self.key(new, &mut list.to)?;
        list.ops.push(RowOp::Insert(&list.to, &list.value));
        self.index(list, None, Some(new), |_| true)
    }

    /// Deletes `row`, locked under `list.key`.
    pub(super) fn delete(&self, list: &mut List, row: &[Datum]) -> Result<()> {
        list.ops.push(RowOp::Delete(&list.key));
        self.index(list, Some(row), None, |_| true)?;
        if self.written.is_some() {
            self.value(row, &mut list.value)?;
        }
        Ok(())
    }

    /// Notes what `new`, stored under `list.to`, refers to; `old` is what it was, under `list.key`.
    #[inline]
    pub(super) fn refer(
        &self,
        list: &mut List,
        new: &[Datum],
        old: Option<&[Datum]>,
    ) -> Result<()> {
        if self.watch.refers.is_empty() {
            return Ok(());
        }
        let old = old.filter(|_| list.key == list.to);
        let (refs, to) = (&mut list.refs, &list.to[..]);
        self.watch
            .refer(self.st, refs, (to, new), (old, self.refers()))
    }

    /// What others may refer to of `old`, which is `new` from now on, or no more.
    pub(super) fn gone(&self, old: &[Datum], new: Option<&[Datum]>) -> Option<Gone> {
        let of = &self.watch.referred;
        if of.is_empty() || new.is_some_and(|new| of.iter().all(|c| is_alike(&old[*c], &new[*c]))) {
            return None;
        }
        let some = |row: &[Datum]| of.iter().map(|c| row[*c].clone()).collect();
        Some(Gone {
            old: some(old),
            new: new.map(some),
        })
    }
}
