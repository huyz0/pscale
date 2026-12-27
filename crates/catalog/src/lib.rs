//! What a database's tables are and where their rows live.
//!
//! - [`key`]: the order-preserving encoding of rows and index entries, and [`entry`], which
//!   builds a row's own keys with it; [`covered`] reads rows back from index entries alone.
//! - [`Database`]: the catalog stored as ordinary rows under the database's prefix, read as a
//!   [`Snapshot`] at a view and cached by version, and the definitions that change it.
//! - [`Directory`]: the databases of a server, and the groups they are in.
//!
//! Design: decision OQ-57.

// The tests' helpers name the crate from outside.
#[cfg(test)]
extern crate self as pscale_catalog;

mod alter;
mod build;
mod comment;
pub mod covered;
mod database;
mod dated;
mod define;
mod depend;
mod directory;
mod divide;
pub mod entry;
mod error;
mod filled;
mod foreign;
mod ids;
mod index;
pub mod key;
mod lock;
mod moved;
mod names;
mod notes;
mod numbers;
mod online;
mod pinned;
mod relations;
mod remove;
mod schema;
mod sequence;
mod shared;
mod sight;
mod snapshot;
mod stored;
mod table;
mod truncate;
mod view;

pub use alter::{Altered, Asker, Cast, Fill, Filled, Rewritten};
pub use build::Building;
pub use database::{Database, Groups, Unnamed};

pub use dated::Dated;
pub use define::{Notice, key_text};
pub use directory::{Directory, Home};
pub use divide::Part;
pub use error::{Error, Violation};
pub use filled::Emptied;
pub use names::index_columns;
pub use notes::Note;
pub use numbers::{Mark, OwnNumbers};
pub use schema::{Schema, Schemas, is_system};
pub use shared::Shared;
pub use sight::TxnCatalog;
pub use snapshot::Snapshot;
pub use table::Table;
pub use view::path_kept;
