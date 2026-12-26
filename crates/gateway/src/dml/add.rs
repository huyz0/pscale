//! What is asked of the store for one row of a write's source.

use pscale_exec::plan::Action;
use pscale_exec::types::Datum;
use pscale_sql::plan::program::WriteKind;
use pscale_txn::{LockMode, RowOp};

use super::list::{List, Row};
use super::look::InTheWay;
use super::{Target, merge, split};
use crate::error::Result;

impl Target<'_> {
    /// Adds the operations of `row`, the one at `at` in its batch, to `list`; true if it fails
    /// after them. `way` is the row that is in its way, if one was seen.
    pub(crate) fn add(
        &mut self,
        list: &mut List,
        at: usize,
        row: &mut Vec<Datum>,
        way: Option<InTheWay>,
    ) -> bool {
        let (from, refs) = (list.ops.len(), list.refs.len());
        let place = std::mem::take(&mut self.place);
        self.on = place.to;
        if let Some(e) = place.refused {
            list.push(Row {
                failure: Some(e),
                ..Row::at(at, from, refs)
            });
            return true;
        }
        let beside = self.beside(row);
        let action = self.action(&beside);
        let (mut seen, mut met, mut gone) = (None, None, None);
        let added = match &self.write.kind {
            WriteKind::Insert => {
                let broken = self.broken(row);
                if self.root.has_row_id() {
                    self.put_row_id(row);
                }
                match way {
                    None => { self.insert(list, row, &broken) }
                        .and_then(|()| self.refer(list, row, None))
                        .and_then(|()| self.check_views(row, &broken)),
                    Some(way) => {
                        { self.check(row, &broken) }.map(|()| met = Some(self.leave(list, way)))
                    }
                }
                .map(|()| false)
            }
            WriteKind::Merge(columns, _) if action == Some(Action::Insert) => {
                let broken = self.broken(row);
                let width = self.root.rows.columns.len();
                *row = split(std::mem::take(row), width, columns).1;
                if self.root.has_row_id() {
                    self.put_row_id(row);
                }
                { self.insert(list, row, &broken) }
                    .and_then(|()| self.refer(list, row, None))
                    .and_then(|()| self.check_views(row, &broken))
                    .map(|()| false)
            }
            WriteKind::Update(columns) | WriteKind::Merge(columns, _)
                if action != Some(Action::Delete) =>
            {
                let broken = self.broken(row);
                let (old, new) = split(std::mem::take(row), self.root.rows.columns.len(), columns);
                // Before the lock: a row refused as the snapshot has it waits for nobody.
                let checked = self
                    .check_share(&new)
                    .and_then(|()| self.check(&new, &broken));
                self.on = place.from;
                checked
                    .and_then(|()| self.key(&old, &mut list.key))
                    .and_then(|()| self.find(&list.key, &mut seen))
                    .and_then(|again| {
                        if again {
                            return Ok(true);
                        }
                        if place.from != place.to {
                            list.ops.push(RowOp::Lock(&list.key, LockMode::Update));
                            self.take_over(list, (&old, &new), place.to)?;
                        } else {
                            let mode = self.mode(&old, &new);
                            list.ops.push(RowOp::Lock(&list.key, mode));
                            self.update(list, (&old, &new), mode)?;
                        }
                        self.refer(list, &new, Some(&old))?;
                        self.check_views(&new, &broken)?;
                        gone = self.gone(&old, Some(&new));
                        *row = new;
                        Ok(false)
                    })
            }
            _ => {
                // Behind it a `MERGE` has the values of its other rows.
                row.truncate(self.root.rows.columns.len());
                { self.key(row, &mut list.key) }
                    .and_then(|()| self.find(&list.key, &mut seen))
                    .and_then(|again| {
                        if again {
                            return Ok(true);
                        }
                        list.ops.push(RowOp::Lock(&list.key, LockMode::Update));
                        gone = self.gone(row, None);
                        self.delete(list, row)?;
                        Ok(false)
                    })
            }
        };
        let kept = match added {
            Ok(true) => return false,
            Ok(false) if met.is_some() => Ok(None),
            Ok(false) => self.kept(list, std::mem::take(row), beside),
            Err(e) => Err(e),
        };
        let (kept, failure) = match kept {
            Ok(kept) => (kept, None),
            Err(e) => (None, Some(e)),
        };
        let failed = failure.is_some();
        list.push(Row {
            at,
            ops: from..list.ops.len(),
            failure,
            met,
            kept,
            seen,
            refs: refs..list.refs.len(),
            gone,
        });
        failed
    }

    /// Notes that a joined write found the row under `key`, and where in `at`; whether it had
    /// before.
    fn find(&mut self, key: &[u8], at: &mut Option<u32>) -> Result<bool> {
        let Some(seen) = &mut self.seen else {
            return Ok(false);
        };
        *at = seen.take(key)?;
        match at.is_none() && self.merge().is_some() {
            true => Err(merge::twice().into()),
            false => Ok(at.is_none()),
        }
    }
}
