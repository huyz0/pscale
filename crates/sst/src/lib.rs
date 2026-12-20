//! pscale's table file on S3: sorted, immutable SSTs read by byte range.
//!
//! The byte layout is [SST format](../../../docs/design/sst-format.md); the reasons are
//! [storage format](../../../docs/design/storage-format.md) and decision OQ-43.
//!
//! - [`writer::SstWriter`] streams sorted entries into an object and returns its
//!   [`meta::SstMeta`], the top index the manifest keeps.
//! - [`reader::Sst::get`] answers a point read in at most three sequential range reads;
//!   [`reader::open`] opens an SST from the object alone.
//! - [`scan::Scan`] plans a range scan: which blocks, coalesced into which reads, in rounds.
//! - [`manifest::SstSet`] is the manifest's list of SSTs, drops and heat hints.
//! - Reads go through [`read::RangeRead`], which `pscale-cache` implements; nothing here
//!   touches S3, a clock or a thread.

pub mod block;
pub mod codec;
pub mod entry;
pub mod error;
pub mod index;
pub mod manifest;
pub mod merge;
pub mod meta;
pub mod read;
pub mod reader;
pub mod ribbon;
pub mod scan;
pub mod writer;
pub mod zone;

pub use entry::{EntryRef, KeyRange, Kind, RangeTombstone};
pub use error::{Error, Result};
pub use meta::SstMeta;
pub use read::RangeRead;
pub use reader::{Lookup, Sst};
pub use writer::{SstWriter, WriterOptions};
