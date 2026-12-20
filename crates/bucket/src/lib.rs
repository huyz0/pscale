//! A bucket's in-memory state. Today: the memtable's MVCC versions.
//!
//! Each key's chain is held oldest-first and read newest-first, which is the
//! SST format's order (key ascending, then commit timestamp descending;
//! docs/design/storage-format.md, decisions OQ-44).

mod memtable;

pub use memtable::{ApplyError, Entry, Memtable, VersionRef};
