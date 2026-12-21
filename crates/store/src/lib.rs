//! The async handle over one replicated group: many sessions, one engine, one log.
//!
//! A [`Store`] owns a group's transaction engine and its log node behind one mutex, held for one
//! operation or one chunk of a scan and never while the log is written or synced. A [`Txn`] is one session's open
//! transaction: an operation that must wait for another becomes a future, woken when the engine
//! says so, with Postgres's `deadlock_timeout` and `lock_timeout`. A commit waits for the log:
//! the first session to need a flush writes and syncs it outside the mutex, and commits that
//! arrive meanwhile share the next one.
//!
//! Design: decision OQ-57.

mod chunk;
mod disk;
mod error;
mod group;
mod keys;
mod txn;

pub use chunk::Chunk;
pub use error::StoreError;
pub use group::{Settings, Store};
pub use keys::{BoxedAead, Keys};
pub use txn::{Ended, Limits, Pin, Txn, blocking};
