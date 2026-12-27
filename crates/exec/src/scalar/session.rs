//! What a session's volatile functions read and change: the clock, the
//! statement's start and two sources of randomness.

mod scanned;

use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use pscale_crypto::SecureRandom;

use super::prng::Prng;
use crate::error::{ExecError, Result, SqlState};
use crate::plan::TableRef;
use crate::sets::Row;
pub use scanned::{Passing, Scanned, Served};

/// From 1970-01-01 to 2000-01-01, in microseconds.
pub(crate) const FROM_1970: i64 = 946_684_800_000_000;
/// The least time between two UUIDs of version 7: a little more than the 4,096th of a
/// millisecond that they tell apart.
const STEP: i64 = 1_000_000 / 4096 + 1;

/// Tells the time, in microseconds of UTC since 2000-01-01.
pub type Now = Box<dyn Fn() -> i64 + Send + Sync>;

/// Whom or what a session is connected as and to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity {
    /// Whose privileges hold now.
    CurrentUser,
    /// Who logged in.
    SessionUser,
    /// The database.
    Database,
    /// The schema that a new table goes to.
    Schema,
}

/// What takes storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SizeOf {
    /// A table without its indexes, or an index, by its number.
    Relation(u32),
    /// All indexes of a table.
    Indexes(u32),
    /// A table with its indexes, or an index.
    Total(u32),
    /// A database.
    Database(u32),
    /// The database of this name, which there has to be.
    Named(String),
}

/// What a session's functions ask of the server that runs it.
pub trait Host: Send + Sync {
    /// The value of the setting `name`, as `SHOW` prints it; `None` if there is none.
    fn setting(&self, name: &str) -> Result<Option<String>>;

    /// The rows of `pg_show_all_settings`.
    fn settings(&self) -> Result<Vec<Row>> {
        Err(ExecError::unsupported("pg_show_all_settings"))
    }

    /// `SET [LOCAL] name = value`, or to its default; the value it has then.
    fn set(&self, name: &str, value: Option<&str>, local: bool) -> Result<String>;

    /// The name of what the session has for `of`; `None` if there is none.
    fn identity(&self, of: Identity) -> Result<Option<String>>;

    /// The error for a setting that there is not.
    fn no_setting(&self, name: &str) -> ExecError;

    /// How far the index is whose name has the parts `name`, in one word. It may wait for a file.
    fn index_status(&self, name: &[String]) -> Result<String>;

    /// `nextval`, `n` times, of the sequence `id`.
    fn next_numbers(&self, id: u32, n: usize) -> Result<Vec<i64>>;

    /// The last number the session took from the sequence `id`, or from any.
    fn last_number(&self, id: Option<u32>) -> Result<i64>;

    /// `setval`; `called` says whether the number itself was given out.
    fn set_number(&self, id: u32, value: i64, called: bool) -> Result<()>;

    /// How far the sequence `id` is, as `SELECT` shows it: `last_value`, `log_cnt` and `is_called`.
    fn number(&self, id: u32) -> Result<(i64, i64, bool)>;

    /// The name of the sequence that column `column` of the table called `table` owns.
    fn serial_sequence(&self, table: &str, column: &str) -> Result<Option<String>>;

    /// About how many bytes each of `of` takes; none for what there is not, or cannot be asked now. It
    /// may wait for files.
    fn sizes(&self, of: &[SizeOf]) -> Result<Vec<Option<i64>>> {
        let _ = of;
        Err(ExecError::unsupported("a size outside a server"))
    }

    /// `pg_export_snapshot`: the name of what the statement sees, for another transaction to see too.
    fn export_snapshot(&self) -> Result<String> {
        Err(ExecError::unsupported("pg_export_snapshot"))
    }

    /// What an index could do for a scan that has passed many rows; none if nothing, or if nobody
    /// wants to know.
    fn passing(&self, _: &Passing<'_>) -> Option<Served> {
        None
    }

    /// A scan for which `served` was the answer has done `now` in all, and `before` when it told last.
    fn scanned(&self, _table: &TableRef, _served: &Served, _before: &Scanned, _now: &Scanned) {}

    /// The rows of `pscale_index_suggestions`.
    fn suggestions(&self) -> Result<Vec<Row>> {
        Err(ExecError::unsupported("index suggestions outside a server"))
    }

    /// The rows of `pscale_unused_indexes`.
    fn unused_indexes(&self) -> Result<Vec<Row>> {
        Err(ExecError::unsupported("unused indexes outside a server"))
    }

    /// Waits for so long, unless the query is asked to stop.
    fn sleep(&self, time: Duration) -> Result<()>;
}

/// One session's, for as long as it lasts.
pub struct Session {
    now: Now,
    host: Option<Box<dyn Host>>,
    statement: AtomicI64,
    random: Mutex<Random>,
}

struct Random {
    secure: Box<dyn SecureRandom + Send>,
    /// Seeded on first use, unless by `setseed` before it.
    drawn: Option<Prng>,
    /// The time in the last UUID of version 7, in nanoseconds since 1970.
    stamped: i64,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut f = f.debug_struct("Session");
        f.field("statement", &self.statement)
            .finish_non_exhaustive()
    }
}

fn no_randomness() -> ExecError {
    ExecError::new(SqlState::InternalError, "could not generate random values")
}

impl Session {
    /// A session that starts now.
    pub fn new(now: Now, secure: Box<dyn SecureRandom + Send>) -> Session {
        Session {
            statement: AtomicI64::new(now()),
            now,
            host: None,
            random: Mutex::new(Random {
                secure,
                drawn: None,
                stamped: 0,
            }),
        }
    }

    /// The same, run by `host`.
    pub fn with_host(mut self, host: Box<dyn Host>) -> Session {
        self.host = Some(host);
        self
    }

    pub(crate) fn host(&self) -> Result<&dyn Host> {
        let none = || ExecError::unsupported("a function of the server outside one");
        self.host.as_deref().ok_or_else(none)
    }

    /// The server that runs it, if one does.
    pub(crate) fn server(&self) -> Option<&dyn Host> {
        self.host.as_deref()
    }

    /// What time it is.
    pub fn now(&self) -> i64 {
        (self.now)()
    }

    /// Begins a statement of the client's; the time it is.
    pub fn begin(&self) -> i64 {
        let now = self.now();
        self.statement.store(now, Relaxed);
        now
    }

    /// When the client's last statement began.
    pub fn statement(&self) -> i64 {
        self.statement.load(Relaxed)
    }

    /// Fills `out` with bytes nobody can foretell.
    pub(crate) fn secret(&self, out: &mut [u8]) -> Result<()> {
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        random.secure.fill(out).map_err(|_| no_randomness())
    }

    /// Times for `n` UUIDs of version 7, in nanoseconds since 1970: the first, and each of the
    /// others `STEP` later. All are later than those given before, whatever the clock says.
    pub(crate) fn stamps(&self, n: usize) -> impl Iterator<Item = i64> + use<> {
        let now = (self.now() + FROM_1970).saturating_mul(1000);
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        let first = now.max(random.stamped + STEP);
        let n = n as i64;
        random.stamped = first + (n - 1).max(0) * STEP;
        (0..n).map(move |i| first + i * STEP)
    }

    /// `setseed`.
    pub(crate) fn seed(&self, seed: f64) {
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        random.drawn = Some(Prng::seeded(seed));
    }

    /// Has `f` draw numbers.
    pub(crate) fn draw<T>(&self, f: impl FnOnce(&mut Prng) -> Result<T>) -> Result<T> {
        let mut random = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        let Random { secure, drawn, .. } = &mut *random;
        if drawn.is_none() {
            let mut seed = [0; 16];
            secure.fill(&mut seed).map_err(|_| no_randomness())?;
            let (a, b) = seed.split_at(8);
            let word = |b: &[u8]| b.iter().fold(0, |v, b| v << 8 | u64::from(*b));
            *drawn = Some(Prng::new(word(a), word(b)));
        }
        drawn.as_mut().map_or_else(|| Err(no_randomness()), f)
    }
}
