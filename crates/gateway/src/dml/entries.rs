//! What a row is in the store: its key, its value and its index entries.

use pscale_catalog::entry::{index_entry, row_key};
use pscale_exec::row::encode;
use pscale_exec::types::Datum;
use pscale_sql::IndexDef;
use pscale_txn::{LockMode, RowOp};

use super::Target;
use super::list::List;
use crate::error::Result;

impl Target<'_> {
    /// Writes the key of `row` over `out`.
    pub(super) fn key(&self, row: &[Datum], out: &mut Vec<u8>) -> Result<()> {
        Ok(row_key(out, self.st.db, &self.table().rows, row)?)
    }

    /// Writes `row` as it is stored over `out`.
    pub(super) fn value(&self, row: &[Datum], out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        Ok(encode(row, &self.root.rows.columns, out)?)
    }

    /// Writes the entries of `new`, whose key is `list.to`, and removes those of `old`, whose key
    /// is `list.key`, in the indexes that are `wanted`.
    pub(super) fn index(
        &self,
        list: &mut List,
        old: Option<&[Datum]>,
        new: Option<&[Datum]>,
        wanted: impl Fn(&IndexDef) -> bool,
    ) -> Result<()> {
        let (db, rows) = (self.st.db, &self.table().rows);
        let List { ops, key, to, .. } = list;
        let [(from_entry, from_value), (to_entry, to_value)] = &mut list.entries;
        for i in self.table().indexes.iter().filter(|i| wanted(i)) {
            let had = old
                .map(|row| index_entry(from_entry, from_value, db, rows, i, row, key))
                .transpose()?;
            let has = new
                .map(|row| index_entry(to_entry, to_value, db, rows, i, row, to))
                .transpose()?;
            let same = had.is_some() && has.is_some() && from_entry == to_entry;
            if same && from_value == to_value {
                continue;
            }
            // Another row may have the entry of one that the index lacks yet.
            let unsure = self.table().unready.contains(&i.id);
            if same && unsure && has == Some(true) {
                ops.push(RowOp::Take(from_entry, from_value));
                ops.push(RowOp::Insert(to_entry, to_value));
                continue;
            }
            if let Some(alone) = has {
                if alone && same {
                    // The row's key changed under it: whoever inserts the same key waits.
                    ops.push(RowOp::Object(to_entry, LockMode::Update));
                }
                ops.push(match alone && !same {
                    true => RowOp::Insert(to_entry, to_value),
                    false => RowOp::Put(to_entry, to_value),
                });
            }
            if let (Some(alone), false) = (had, same) {
                if alone && unsure {
                    ops.push(RowOp::Take(from_entry, from_value));
                    continue;
                }
                if alone {
                    // Whoever inserts the same key waits for this row's fate.
                    ops.push(RowOp::Object(from_entry, LockMode::Update));
                }
                ops.push(RowOp::Delete(from_entry));
            }
        }
        Ok(())
    }

    pub(super) fn put_row_id(&self, row: &mut [Datum]) {
        if let Some(id) = self.root.row_id().and_then(|at| row.get_mut(at)) {
            *id = Datum::Int8(self.st.tenure.next_row_id());
        }
    }
}
