//! Storage work on a bucket's files that consumes its log (decision OQ-58): folding frozen memory
//! into L0 SSTs, compacting them ([`compact`], decision OQ-54), and deleting what no manifest
//! names.
//!
//! [`flush()`](flush::flush), [`compact::run`] and the [`Ledger`] do no I/O of their own. A
//! [`Folder`] does one leader's work against the object store, and [`maintain()`] drives it for a
//! [`Host`]: the node's engine and log.

pub mod compact;
mod digest;
mod error;
mod files;
pub mod flush;
pub mod folder;
pub mod indexes;
pub mod ledger;
pub mod maintain;
mod objects;
pub mod record;
mod settings;
mod tenure;

pub use error::FoldError;
pub use files::{Files, Replaced, Shared};
pub use folder::{Failed, Folder, Planned, later};
pub use futures_util::future::BoxFuture;
pub use indexes::{Indexes, Reading, Rows, RowsError};
pub use ledger::{Claim, Ledger, Logged};
pub use maintain::{Host, Round, Work, maintain};
pub use record::{Installed, MAX_OUTPUTS, Record, pack_id, sst_id};
pub use settings::{Settings, Storage};
pub use tenure::{Held, Tenure};
