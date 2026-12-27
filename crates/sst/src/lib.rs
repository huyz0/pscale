//! pscale's table file on S3: sorted, immutable SSTs read by byte range.
//!
//! The byte layout is [SST format](../../../docs/design/sst-format.md) v6; the reasons are
//! [storage format](../../../docs/design/storage-format.md) and decisions OQ-43 and OQ-48.
//!
//! - [`writer::SstWriter`] streams sorted entries into an object, sealing every section under
//!   its database's key from a [`crypt::Keyring`], and returns its [`meta::SstMeta`], the
//!   directory the manifest keeps.
//! - [`reader::Sst::get`] answers a point read in two sequential reads for a small database
//!   and three for a large one; [`reader::open`] opens an SST from the object alone.
//! - [`scan::Scan`] plans a range scan: which blocks, coalesced into which reads, in rounds.
//! - [`manifest::SstSet`] is the manifest's list of SSTs, drops and heat hints, with key bounds
//!   sealed past their ids ([`bound::Bound`]).
//! - [`check()`] reads a finished file again, whole, and holds it against what was to be in it.
//! - Sections come decoded through [`source::Sections`], which `pscale-cache` implements with
//!   its managed pages; nothing here touches S3, a clock, a thread or a cipher of its own.

pub mod block;
pub mod bound;
mod cached;
mod check;
pub mod codec;
mod count;
pub mod crypt;
mod decode;
pub mod entry;
pub mod error;
mod few;
pub mod footer;
mod heads;
pub mod index;
mod lookup;
pub mod manifest;
mod many;
pub mod merge;
pub mod meta;
pub mod over;
pub mod read;
pub mod reader;
pub mod region;
pub mod ribbon;
mod row;
pub mod scan;
pub mod section;
pub mod source;
pub mod static_zstd;
pub mod sum;
mod tail;
pub mod writer;
pub mod zone;

pub use check::{Expect, check};
pub use count::Counted;
pub use crypt::Keyring;
pub use entry::{EntryRef, KeyRange, Kind, RangeTombstone};
pub use error::{Error, Result};
pub use few::{Few, FewEntry};
pub use lookup::Lookup;
pub use meta::SstMeta;
pub use read::RangeRead;
pub use reader::Sst;
pub use source::{Bufs, HeapOut, Out, Sections, Uncached};
pub use sum::{Hashed, Sum};
pub use writer::{SstWriter, WriterOptions};

#[cfg(test)]
pub(crate) mod testkit {
    use crate as sst;
    include!("testkit.rs");
}
