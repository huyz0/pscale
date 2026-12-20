//! A bucket's in-memory state. Today: the memtable's MVCC versions.
//!
//! Version order matches the SST format: key ascending, then commit
//! timestamp descending (docs/design/storage-format.md, decisions OQ-44).

mod memtable;

pub use memtable::{ApplyError, Entry, Memtable, VersionRef};
