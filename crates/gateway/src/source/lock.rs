//! `FOR UPDATE` and the like: the rows that the executor asks to lock.

use pscale_catalog::key;
use pscale_exec::ops::{Found, ToLock};
use pscale_exec::plan::{RowLock, Strength};
use pscale_exec::{ExecError, Result, SqlState};
use pscale_store::StoreError;
use pscale_txn::{Current, IfHeld, LockMode, RowOp, RowOps, TxnError};

use super::{Reader, store_error, wait};

/// The mode of a row's lock.
fn mode(strength: Strength) -> LockMode {
    match strength {
        Strength::KeyShare => LockMode::KeyShare,
        Strength::Share => LockMode::Share,
        Strength::NoKeyUpdate => LockMode::NoKeyUpdate,
        Strength::Update => LockMode::Update,
    }
}

/// `heap_lock_tuple`'s failures, as `ExecLockRows` words them.
fn failed(e: StoreError) -> ExecError {
    let changed = [TxnError::SerializationFailure, TxnError::ConcurrentDelete];
    if !changed.map(StoreError::Txn).contains(&e) {
        return store_error(e);
    }
    ExecError::new(
        SqlState::Source(e.sqlstate()),
        "could not serialize access due to concurrent update",
    )
}

/// `NOWAIT` met another's lock.
fn held(lock: &RowLock) -> ExecError {
    let table = &lock.table.name;
    ExecError::new(
        SqlState::Source(StoreError::LockTimeout.sqlstate()),
        format!("could not obtain lock on row in relation \"{table}\""),
    )
}

impl Reader {
    /// [`pscale_exec::ops::TableSource::lock`]. A row that another transaction has holds the thread
    /// until that ends, like every wait of the executor.
    pub(super) fn lock_rows(&self, of: ToLock<'_>, want: usize) -> Result<Vec<Found>> {
        if of.lock.table.is_divided() {
            return super::divided::lock(self, of, want);
        }
        let ToLock {
            lock,
            columns,
            rows,
        } = of;
        let mut ops = RowOps::default();
        let mut k = self.prefix(self.here(&lock.table)?, 0)?;
        for &row in rows {
            k.truncate(key::PREFIX);
            for &c in &lock.key {
                key::push(&mut k, &columns[c].datum(row as usize))?;
            }
            ops.push(RowOp::Lock(&k, mode(lock.strength)));
        }
        let if_held = match lock.held {
            pscale_exec::plan::IfHeld::Wait => IfHeld::Wait,
            pscale_exec::plan::IfHeld::Skip => IfHeld::Skip,
            pscale_exec::plan::IfHeld::Fail => IfHeld::Stop,
        };
        // Without places all are in the transaction's own group, whichever is named.
        let own = self.table_of(&lock.table)?;
        let groups = own.map_or(&[0][..], |t| t.groups());
        wait(&self.stop, async {
            let at = self
                .txn
                .at_all(groups, Vec::new)
                .await
                .map_err(store_error)?;
            let now = at.lock_rows(self.view, &ops, (if_held, want)).await;
            let now = now.map_err(failed)?;
            let found = now.into_iter().map(|now| {
                Ok(match now {
                    Current::Same => Found::Same,
                    Current::Held if if_held == IfHeld::Stop => return Err(held(lock)),
                    Current::Deleted | Current::SelfModified | Current::Held => Found::Gone,
                    Current::Changed(key) => Found::Changed(key.into_vec()),
                })
            });
            found.collect()
        })?
    }

    /// [`pscale_exec::ops::TableSource::locked`].
    pub(super) fn locked_row(&self, lock: &RowLock, key: &[u8], out: &mut Vec<u8>) -> Result<bool> {
        let table = match lock.table.is_divided() {
            true => super::divided::holder(self, key)?,
            false => self.here(&lock.table)?,
        };
        let group = self.group_of(table)?.unwrap_or_default();
        let found = wait(&self.stop, async {
            let at = self.txn.at(group).await.map_err(store_error)?;
            let read = at.read_latest(key, |row| {
                out.clear();
                out.extend_from_slice(row.unwrap_or_default());
                row.is_some()
            });
            read.await.map_err(store_error)
        })??;
        if found {
            *out = table.whole(std::mem::take(out))?;
        }
        Ok(found)
    }
}
