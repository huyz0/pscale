//! The async handle over one replicated group: many sessions, one engine, one log.
//!
//! A [`Store`] owns a group's transaction engine and its log node behind one lock, held for one
//! operation or one chunk of a scan and never while the log is written or synced. Reads that
//! change nothing in the engine share it. A [`Txn`] is one session's open
//! transaction: an operation that must wait for another becomes a future, woken when the engine
//! says so, with Postgres's `deadlock_timeout` and `lock_timeout`. A commit waits for the log:
//! the first session to need a flush writes and syncs it outside the lock, and commits that
//! arrive meanwhile share the next one.
//!
//! A store opened with files ([`Store::open_with_files`]) keeps only recent commits in memory:
//! [`Store::maintain`] folds the rest into the object store (decision OQ-58), and a read that
//! memory does not answer goes on there, outside the lock.
//!
//! Design: decision OQ-57.

// The tests' helpers name the crate from outside.
#[cfg(test)]
extern crate self as pscale_store;

mod begin;
mod bell;
mod carry;
mod chunk;
mod commit;
mod cut;
mod disk;
mod due;
mod error;
mod few;
mod files;
mod group;
mod kept;
mod keys;
mod lapse;
mod limits;
mod lock;
mod locked;
mod many;
mod member;
mod merge;
mod part;
mod pin;
mod round;
mod rows;
mod sight;
mod store;
mod tail;
mod tap;
#[cfg(test)]
mod tests;
mod time;
mod txn;
mod wait;
mod waiter;
mod weigh;

pub use chunk::Chunk;
pub use cut::{MAX_PARTS, PART_KEYS};
pub use error::StoreError;
pub use files::FileSettings;

pub use kept::Kept;
pub use keys::{BoxedAead, Keys};
pub use limits::Limits;
pub use many::LOOKUPS;
pub use member::{Cluster, Peers};
pub use part::{At, Elsewhere, Fragment, Fragments, Later, Led, Over, PART, Pipe};
pub use pin::Pin;
pub use pscale_sst::{KeyRange, over};
pub use round::{ROUNDS, Round};
pub use sight::{Sight, Start};
pub use store::{GroupSettings, Settings, Store};
pub use txn::{Ended, Txn, blocking};
pub use weigh::Weight;
