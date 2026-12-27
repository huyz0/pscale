//! What a running query asks its session: a setting's value, to set one, to wait.
//!
//! The query may run on after the session has gone back to its client, so it holds no reference
//! to the session: the session lends its settings before a query runs, and takes back what
//! became of them after.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use pscale_exec::plan::TableRef;
use pscale_exec::scalar::session::{Host, Identity, Passing, Scanned, Served, SizeOf};
use pscale_exec::sets::Row;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::SqlError;
use pscale_store::{Txn, blocking};
use tokio::runtime::Handle;

use crate::block::Modes;
use crate::block::export::Exported;
use crate::command::{is_mode, shown};
use crate::error::Failure;
use crate::guc::Gucs;
use crate::search;
use crate::sequences::Numbers;
use crate::service::Open;
use crate::session::Session;
use crate::stop::Stop;

/// How many of a node's queries may sleep at once: each keeps a thread.
const SLEEPERS: usize = 256;

/// The settings a session lent to its query.
#[derive(Default)]
pub(crate) struct Lent {
    state: Mutex<Option<(Gucs, Modes)>>,
    /// The transaction that the query runs in.
    txn: Mutex<Weak<Txn>>,
    /// Whether a query set one since.
    changed: AtomicBool,
    pub(crate) numbers: Numbers,
    pub(crate) exported: Exported,
}

impl Lent {
    /// Before a query runs: it reads and sets these.
    pub(crate) fn lend(&self, gucs: &Gucs, modes: Modes) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *state {
            Some((lent, m)) if lent.is_same(gucs) => *m = modes,
            state => *state = Some((gucs.clone(), modes)),
        }
    }

    fn lend_txn(&self, txn: Option<&Arc<Txn>>) {
        let mut lent = self.txn.lock().unwrap_or_else(PoisonError::into_inner);
        match txn {
            Some(txn) if std::ptr::eq(lent.as_ptr(), Arc::as_ptr(txn)) => {}
            txn => *lent = txn.map(Arc::downgrade).unwrap_or_default(),
        }
    }

    pub(crate) fn txn(&self) -> Option<Arc<Txn>> {
        let lent = self.txn.lock().unwrap_or_else(PoisonError::into_inner);
        lent.upgrade()
    }

    /// After it ran: whether it set any, which `gucs` then has too.
    pub(crate) fn take_back(&self, gucs: &mut Gucs) -> bool {
        // Only the session's own query sets it, which has returned.
        if !self.changed.swap(false, Relaxed) {
            return false;
        }
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((lent, _)) = &*state {
            gucs.follow(lent);
        }
        true
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut Gucs, Modes) -> Result<T>) -> Result<T> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *state {
            Some((gucs, modes)) => f(gucs, *modes),
            None => Err(ExecError::unsupported("a setting outside a statement")),
        }
    }
}

impl Session {
    /// Before a query runs a step, which may read the settings and set them.
    pub(crate) fn lend(&self) {
        self.block.lent.lend(&self.gucs, *self.block.modes());
        self.block.lent.lend_txn(self.block.begun());
        self.block.lent.exported.lend(self.block.is_nested());
    }

    /// After a step went well: the settings are what it made of them. What one that failed set
    /// is undone with its transaction.
    pub(crate) fn take_back(&mut self) {
        if self.block.lent.take_back(&mut self.gucs)
            && let Some(t) = self.block.begun()
        {
            t.set_limits(self.gucs.get().limits);
        }
    }
}

/// A session, to its queries.
pub(crate) struct Caller {
    /// The name of the database.
    pub(crate) database: String,
    /// The session has it as long as it has queries.
    pub(crate) open: Weak<Open>,
    pub(crate) lent: Arc<Lent>,
    pub(crate) stop: Arc<Stop>,
    /// The node's queries that sleep now.
    pub(crate) asleep: Arc<AtomicUsize>,
}

/// A query counted as asleep, until dropped.
struct Asleep<'a>(&'a AtomicUsize);

impl Drop for Asleep<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

impl Host for Caller {
    fn setting(&self, name: &str) -> Result<Option<String>> {
        self.lent
            .with(|gucs, modes| match shown(gucs, modes, name) {
                Ok(v) => Ok(Some(v)),
                Err(e) if e.code == pscale_sql::SqlState::UNDEFINED_OBJECT => Ok(None),
                Err(e) => Err(exec_error(e)),
            })
    }

    fn settings(&self) -> Result<Vec<Row>> {
        self.lent.with(|gucs, modes| {
            gucs.rows(|name| shown(gucs, modes, name).ok().filter(|_| is_mode(name)))
        })
    }

    fn identity(&self, of: Identity) -> Result<Option<String>> {
        self.lent.with(|gucs, _| {
            Ok(match of {
                Identity::CurrentUser | Identity::SessionUser => Some(gucs.user().into()),
                Identity::Database => Some(self.database.clone()),
                Identity::Schema => {
                    let (mut path, seen) = (gucs.get().bind.search_path.iter(), gucs.seen());
                    let is_there = |s: &&String| seen.as_ref().is_some_and(|c| c.has_schema(s));
                    path.find(is_there).cloned()
                }
            })
        })
    }

    fn no_setting(&self, name: &str) -> ExecError {
        exec_error(crate::guc::unrecognized(name))
    }

    fn set(&self, name: &str, value: Option<&str>, local: bool) -> Result<String> {
        self.lent.with(|gucs, modes| {
            if is_mode(name) {
                let e = "set_config of a mode of the transaction";
                return Err(ExecError::unsupported(e));
            }
            gucs.set_text(name, value, local).map_err(exec_error)?;
            self.changed();
            shown(gucs, modes, name).map_err(exec_error)
        })
    }

    fn index_status(&self, name: &[String]) -> Result<String> {
        self.stop.interrupt.check()?;
        let path = self
            .lent
            .with(|gucs, _| Ok(gucs.get().bind.search_path.clone()))?;
        let gone = || ExecError::unsupported("an index's status outside a session");
        let open = self.open.upgrade().ok_or_else(gone)?;
        let status = search::status(&open.data, open.keeper.as_deref(), name, &path);
        let status = async { Ok::<_, Failure>(status.await) };
        let status = blocking(|| Handle::current().block_on(self.stop.unless(pin!(status))));
        match status {
            Ok(status) => status.map(Into::into),
            // It was asked to stop.
            Err(e) => {
                self.stop.interrupt.check()?;
                Err(ExecError::new(SqlState::InternalError, e.0.message))
            }
        }
    }

    fn next_numbers(&self, id: u32, n: usize) -> Result<Vec<i64>> {
        self.next(id, n)
    }

    fn last_number(&self, id: Option<u32>) -> Result<i64> {
        self.last(id)
    }

    fn set_number(&self, id: u32, value: i64, called: bool) -> Result<()> {
        self.set_last(id, value, called)
    }

    fn number(&self, id: u32) -> Result<(i64, i64, bool)> {
        self.state(id)
    }

    fn serial_sequence(&self, table: &str, column: &str) -> Result<Option<String>> {
        self.serial(table, column)
    }

    fn sizes(&self, of: &[SizeOf]) -> Result<Vec<Option<i64>>> {
        self.bytes(of)
    }

    fn passing(&self, scan: &Passing<'_>) -> Option<Served> {
        self.passed(scan)
    }

    fn scanned(&self, table: &TableRef, served: &Served, before: &Scanned, now: &Scanned) {
        self.passed_more(table, served, [before, now]);
    }

    fn suggestions(&self) -> Result<Vec<Row>> {
        self.suggested()
    }

    fn unused_indexes(&self) -> Result<Vec<Row>> {
        self.unread()
    }

    fn export_snapshot(&self) -> Result<String> {
        let gone = || ExecError::unsupported("a snapshot outside a session");
        let open = self.open.upgrade().ok_or_else(gone)?;
        let txn = self.lent.txn().ok_or_else(gone)?;
        self.wait(self.lent.exported.export(&txn, &open.data))
    }

    fn sleep(&self, time: Duration) -> Result<()> {
        self.stop.interrupt.check()?;
        if time.is_zero() {
            return Ok(());
        }
        let before = self.asleep.fetch_add(1, Relaxed);
        let _asleep = Asleep(&self.asleep);
        if before >= SLEEPERS {
            let e = format!("more than {SLEEPERS} queries of this node sleep");
            return Err(ExecError::new(SqlState::Source("53000"), e));
        }
        let nap = async {
            tokio::time::sleep(time).await;
            Ok::<_, Failure>(())
        };
        // Why it woke early is asked of the interrupt, which has the executor's error for it.
        let _ = blocking(|| Handle::current().block_on(self.stop.unless(pin!(nap))));
        self.stop.interrupt.check()
    }
}

impl Caller {
    fn changed(&self) {
        self.lent.changed.store(true, Relaxed);
    }
}

/// An error of the settings as the executor's.
pub(crate) fn exec_error(e: SqlError) -> ExecError {
    const OTHERS: [&str; 8] = [
        "42704", "55P02", "42602", "2200H", "42P01", "42703", "25001", "54000",
    ];
    let other = { OTHERS.iter() }.find(|c| c.as_bytes() == e.code.0);
    let state = match &e.code.0 {
        _ if let Some(other) = other => SqlState::Source(other),
        b"22023" => SqlState::InvalidParameterValue,
        b"53200" => SqlState::OutOfMemory,
        b"0A000" => SqlState::FeatureNotSupported,
        _ => SqlState::InternalError,
    };
    let mut out = ExecError::new(state, e.message);
    out.detail = e.detail.map(Into::into);
    out.hint = e.hint.map(Into::into);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_many_queries_of_a_node_sleep_and_no_more() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let caller = Caller {
            database: String::new(),
            open: Weak::new(),
            lent: Arc::default(),
            stop: Arc::default(),
            asleep: Arc::new(AtomicUsize::new(SLEEPERS - 1)),
        };
        let ms = Duration::from_millis;
        let slept = runtime.block_on(async { caller.sleep(ms(1)) });
        assert_eq!(slept, Ok(()));
        // The one before is no longer counted.
        assert_eq!(caller.asleep.fetch_add(1, Relaxed), SLEEPERS - 1);
        let e = runtime.block_on(async { caller.sleep(ms(1)) }).unwrap_err();
        assert_eq!(e.state.code(), "53000");
        assert_eq!(caller.asleep.load(Relaxed), SLEEPERS);
        // One that does not wait takes no thread.
        assert_eq!(caller.sleep(ms(0)), Ok(()));
    }
}
