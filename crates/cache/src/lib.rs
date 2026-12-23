//! pscale's block cache (architecture §4.1, layer 1; [cache and blob] §4, OQ-45).
//!
//! A read asks for a range of an immutable object through a [`CachedObject`]. It is answered
//! from RAM (S3-FIFO, with a protected pool for metadata and scans kept out), then from the NVMe
//! region log (verified on every read, surviving restarts), then by one GET through
//! `pscale_blob::Blob` that every concurrent reader of the same range shares. [`Cache::warm`]
//! fetches a heat hint's ranges in the background.
//!
//! [cache and blob]: ../../../docs/design/cache-and-blob.md

mod cache;
mod device;
mod key;
mod nvme;
mod pages;
mod ram;

pub use cache::{
    Cache, CacheSettings, CacheStats, CachedObject, MAX_COALESCED_SPAN, Verifier, WarmReport,
};
pub use device::{ALIGN, BlockDevice, FileDevice, MemDevice};
pub use key::{BlockKey, CacheClass};
pub use nvme::{NvmeSettings, NvmeStats};
pub use pages::{
    CacheError, Grant, KEPT_MAX, KeptKind, KeptWork, PAGE, PageLock, PageSettings, PageSink,
    Reserved, RevokeReport, Span, wipe,
};
pub use ram::{ENTRY_OVERHEAD, Ram};
