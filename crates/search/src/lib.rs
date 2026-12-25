//! Vector and full-text indexes over transactional rows
//! ([design](../../../docs/design/search.md), decisions OQ-63, OQ-64 and OQ-72).
//!
//! - [`pack`]: the object that holds what one fold or one merge wrote, for any number of
//!   indexes, each segment sealed under its database's key.
//! - [`directory`] and [`open`]: a segment's files in locked memory, read from a pack or
//!   being written.
//! - [`paged`]: the pages of large segments, which searches read as they need them.
//! - [`memory`]: a database's budget for all of that.
//! - [`index`]: one bucket's part of an index, open: it takes commits, answers searches, and
//!   writes and merges segments.
//! - [`set`]: which segments each index of a bucket has, and in what state it is: plain data
//!   that the bucket's manifest carries.
//! - [`service`]: a node's indexes: it opens them, hands them the commits, seals them with each fold,
//!   and creates, builds, merges and drops them between folds.
//! - [`columns`]: other columns beside, and conditions over them.
//! - [`vectors`]: the index over a column of vectors.
//! - [`ranked`]: the index that ranks texts by BM25.
//! - [`words`]: the index over the lexemes of a text.

pub mod columns;
pub mod directory;
pub mod index;
pub mod memory;
pub mod open;
pub mod pack;
pub mod paged;
pub mod ranked;
pub mod service;
pub mod set;
pub mod vectors;
pub mod words;

pub use directory::PackDirectory;
pub use index::{Definition, Files, IndexError, Refused, SearchIndex};
pub use memory::{Memory, Room};
pub use pack::{Pack, PackRef, PackWriter, Region};
pub use paged::{Limits, Pages, Tasks};
pub use pscale_sst::{Error, Keyring, Result};
pub use service::{Handover, Meaning, Meanings, Service, Status};
pub use set::{Index, IndexSet, Seal, Segment, State};
