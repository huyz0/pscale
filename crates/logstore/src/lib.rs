//! The txlog's local log: every Raft group of a node in one append-only file set, written in
//! flushes of whole 4 KiB blocks with one `fdatasync` each, CRC32C on every record, replayed
//! at startup into each group's hard state and entries.
//!
//! Records arrive already sealed (`pscale-txlog` encrypts them); this crate never sees
//! plaintext. The disk is a [`pscale_sim::LogDisk`]: [`DirDisk`] on a real directory with
//! direct I/O, `pscale_sim::SimDisk` in tests and simulation.

mod aligned;
mod direct;
mod format;
mod replay;
mod store;

pub use aligned::AlignedBuf;
pub use direct::DirDisk;
pub use format::BLOCK;
pub use replay::{GroupLog, OpenError};
pub use store::{LogStore, Options};
