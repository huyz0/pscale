//! `pg_export_snapshot` and `SET TRANSACTION SNAPSHOT`: two transactions that see the same.
//!
//! A snapshot's name holds all that there is to it, its database and its time, so that a session of
//! any node can read by it and nothing keeps a list. The transaction that exported it holds its
//! versions until it ends, in every group that the database's tables lie in.

use std::sync::{Mutex, MutexGuard, PoisonError};

use pscale_catalog::{Database, Error};
use pscale_clock::Timestamp;
use pscale_exec::{ExecError, SqlState};
use pscale_sql::SqlError;
use pscale_store::{Limits, Pin, Txn};

use super::{ACTIVE, Block};
use crate::error::{Result, fail};

/// How many snapshots a transaction exports at most: each holds a view until it ends.
const MOST: usize = 1024;

/// The snapshots that a session's transaction exported.
#[derive(Default)]
pub(crate) struct Exported(Mutex<Held>);

#[derive(Default)]
struct Held {
    /// Whether the transaction is in a savepoint.
    nested: bool,
    pins: Vec<Pin>,
}

impl Exported {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Before a query runs.
    pub(crate) fn lend(&self, nested: bool) {
        self.held().nested = nested;
    }

    /// The transaction ended.
    pub(crate) fn forget(&self) {
        let pins = std::mem::take(&mut self.held().pins);
        drop(pins);
    }

    /// `ExportSnapshot`: the name of what `txn`'s newest statement sees in `db`, kept from now on. Its own
    /// writes are not in it.
    pub(crate) async fn export(
        &self,
        txn: &Txn,
        db: &Database,
    ) -> std::result::Result<String, Error> {
        let ts = txn.look().await?.ts();
        if self.check(ts)? {
            let pin = db.pin(txn).await?;
            self.held().pins.push(pin);
        }
        Ok(name(db.id(), ts))
    }

    /// Whether the snapshot `ts` can be exported and is not kept yet.
    fn check(&self, ts: Timestamp) -> pscale_exec::Result<bool> {
        let held = self.held();
        if held.nested {
            let e = "cannot export a snapshot from a subtransaction";
            return Err(ExecError::new(SqlState::Source("25001"), e));
        }
        // The same again needs no second pin.
        let is_new = held.pins.last().is_none_or(|p| p.view().ts() != ts);
        if is_new && held.pins.len() == MOST {
            let e = format!("a transaction can export no more than {MOST} snapshots");
            return Err(ExecError::new(SqlState::Source("54000"), e));
        }
        Ok(is_new)
    }
}

fn name(db: u64, ts: Timestamp) -> String {
    format!("{db:08X}-{:016X}-1", ts.as_u64())
}

/// The database and the time that `id` names, `None` if no snapshot can have that name.
fn named(id: &str) -> Option<(u64, Timestamp)> {
    let mut parts = id.split('-').map(|p| u64::from_str_radix(p, 16).ok());
    let (db, ts) = (parts.next()??, Timestamp::from_u64(parts.next()??));
    (name(db, ts) == id).then_some((db, ts))
}

impl Block {
    /// Whether it is in a savepoint.
    pub(crate) fn is_nested(&self) -> bool {
        !self.savepoints.is_empty()
    }

    /// `ImportSnapshot`: the transaction sees what the one that exported `id` does.
    pub(crate) async fn import(&mut self, id: &str, db: &Database, limits: Limits) -> Result<()> {
        let read = match self.begun() {
            Some(txn) => txn.has_read().map_err(Error::from)?,
            None => false,
        };
        if read || self.is_nested() {
            let e = "SET TRANSACTION SNAPSHOT must be called before any query";
            return fail(ACTIVE, e);
        }
        if !self.one_snapshot() {
            let e = "a snapshot-importing transaction must have isolation level SERIALIZABLE or REPEATABLE READ";
            return fail(b"0A000", e);
        }
        if !(id.bytes()).all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F' | b'-')) {
            return fail(b"22023", format!("invalid snapshot identifier: \"{id}\""));
        }
        let none = || format!("snapshot \"{id}\" does not exist");
        let Some((of, ts)) = named(id) else {
            return fail(b"42704", none());
        };
        if super::isolation(self.modes.level) == pscale_txn::Isolation::Serializable {
            // Those that wrote since have ended, and nothing they left says what it conflicts with.
            return Err(SqlError::unsupported(
                "SERIALIZABLE with a snapshot of another transaction",
            )
            .into());
        }
        if of != db.id() {
            let e = "cannot import a snapshot from a different database";
            return fail(b"0A000", e);
        }
        let txn = self.txn(db, limits)?;
        match txn.see_as(ts, of).await.map_err(Error::from)? {
            true => Ok(()),
            false => fail(b"42704", none()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_says_the_database_and_the_time() {
        let ts = Timestamp::from_parts(0x0012_3456_789A, 3);
        for db in [5, 1 << 40] {
            assert_eq!(named(&name(db, ts)), Some((db, ts)));
        }
        let id = name(5, ts);
        assert!(id.starts_with("00000005-") && id.ends_with("-1"));
        for bad in [
            "",
            "-",
            "FFF-FFF-F",
            &id[1..],
            &format!("{id}-1"),
            &id.replace("-1", "-2"),
        ] {
            assert_eq!(named(bad), None, "{bad}");
        }
    }
}
