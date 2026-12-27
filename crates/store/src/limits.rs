//! How long a transaction waits.

use std::time::Duration;

/// How long a transaction waits for a lock. They stand in for
/// [`BeginOptions::deadlock_timeout`](pscale_txn::BeginOptions), which the store does not read.
/// Neither applies to a read that waits for a commit on its way to the disk: Postgres's reads
/// take no lock, and that wait ends with the flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// `deadlock_timeout`: a wait this long looks for a cycle.
    pub deadlock: Duration,
    /// `lock_timeout`: a wait this long fails; `None` waits for ever.
    pub lock: Option<Duration>,
    /// Who begins it, for a caller that numbers its sessions: a commit of the only session at
    /// work syncs the log on its own thread, where one of several first hands the runtime's
    /// other tasks to another thread, which costs more than the sync itself.
    pub session: Option<u64>,
    /// `COMMIT` does not wait for late merges, for which who commits has to wait before, and fails instead of
    /// waiting for long for the outcome of another's: what it has locked keeps others from their work. It is
    /// rolled back then, and may be tried again.
    pub prompt: bool,
}

impl Default for Limits {
    /// Postgres's: one second, and no limit.
    fn default() -> Self {
        Self {
            deadlock: Duration::from_secs(1),
            lock: None,
            session: None,
            prompt: false,
        }
    }
}
