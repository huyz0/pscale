//! Asking a running query to stop. Operators look between batches, so a
//! query ends within one batch's work or one sort.

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

use crate::error::{ExecError, Result, SqlState};

/// Why a query should stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    /// A cancel request.
    Cancel = 1,
    /// `statement_timeout` passed.
    Timeout = 2,
    /// The server shuts down.
    Shutdown = 3,
}

impl Reason {
    /// The error Postgres raises for it.
    pub fn error(self) -> ExecError {
        let (state, message) = match self {
            Reason::Cancel => (
                SqlState::QueryCanceled,
                "canceling statement due to user request",
            ),
            Reason::Timeout => (
                SqlState::QueryCanceled,
                "canceling statement due to statement timeout",
            ),
            Reason::Shutdown => (
                SqlState::AdminShutdown,
                "terminating connection due to administrator command",
            ),
        };
        ExecError::new(state, message)
    }
}

/// A session's request to stop its query, set from another thread.
#[derive(Debug, Default)]
pub struct Interrupt(AtomicU8);

impl Interrupt {
    /// Nothing asked.
    pub fn new() -> Interrupt {
        Interrupt::default()
    }

    /// Asks the query to stop; a shutdown is not replaced by anything less.
    pub fn set(&self, reason: Reason) {
        self.0.fetch_max(reason as u8, Relaxed);
    }

    /// Forgets the request: the next statement begins. A shutdown stays.
    pub fn clear(&self) {
        let keep = |v| (v != Reason::Shutdown as u8).then_some(0);
        // An error is a shutdown kept.
        let _ = self.0.fetch_update(Relaxed, Relaxed, keep);
    }

    /// What was asked, if anything.
    pub fn get(&self) -> Option<Reason> {
        match self.0.load(Relaxed) {
            0 => None,
            1 => Some(Reason::Cancel),
            2 => Some(Reason::Timeout),
            _ => Some(Reason::Shutdown),
        }
    }

    /// Fails if a stop was asked for.
    #[inline]
    pub fn check(&self) -> Result<()> {
        match self.get() {
            None => Ok(()),
            Some(r) => Err(r.error()),
        }
    }
}
