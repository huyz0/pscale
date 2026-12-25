//! What a row that is written asks of the store.

use pscale_exec::types::Datum;
use pscale_sql::IndexDef;
use pscale_txn::{LockMode, RowOp};

use super::Target;
use super::list::List;
use crate::error::Result;

impl Target<'_> {
    /// Inserts `row`, which has its row id.
    pub(super) fn insert(&self, list: &mut List, row: &[Datum], broken: Datum) -> Result<()> {
        self.check(row, &broken)?;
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

    /// Deletes `row`, locked under `list.key`.
    pub(super) fn delete(&self, list: &mut List, row: &[Datum]) -> Result<()> {
        list.ops.push(RowOp::Delete(&list.key));
        self.index(list, Some(row), None, |_| true)?;
        if self.written.is_some() {
            self.value(row, &mut list.value)?;
        }
        Ok(())
    }
}
