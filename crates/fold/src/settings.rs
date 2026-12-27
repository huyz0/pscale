//! What a folder works with.

use std::sync::Arc;
use std::time::Duration;

use pscale_blob::Blob;
use pscale_cache::Cache;
use pscale_sst::{Keyring, WriterOptions};

use crate::compact::{DeadRows, Options, Policy};

/// What a bucket's folds and compactions use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// How L0 files are written.
    pub flush: WriterOptions,
    /// Whether each is read again before it is sent, as [`Options::read_back`] has it for merges (OQ-121).
    pub read_back: bool,
    /// How compactions write.
    pub compact: Options,
    /// When to compact.
    pub policy: Policy,
    /// When dead rows alone start a compaction.
    pub dead: DeadRows,
    /// `storage.merge_for_reads`: files are merged, too, once reads wasted as much on them as the merge costs, at
    /// the prices of `dead`.
    pub for_reads: bool,
    /// `storage.retire_after`: how long an object no manifest names is kept.
    pub retire_after: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            flush: WriterOptions::default(),
            read_back: true,
            compact: Options::default(),
            policy: Policy::default(),
            dead: DeadRows::default(),
            for_reads: true,
            retire_after: Duration::from_secs(3600),
        }
    }
}

/// Where a bucket's files are.
#[derive(Clone)]
pub struct Storage {
    /// The object store.
    pub blob: Blob,
    /// What reads go through.
    pub cache: Cache,
    /// The databases' keys.
    pub keys: Arc<dyn Keyring>,
}
