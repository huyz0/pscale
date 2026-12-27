//! The transaction log of a node: every Raft group it votes in, over one log store.
//!
//! Records are sealed per database above the log engine ([`seal`]); a node closes each group's
//! window of records into one Raft entry, persists every group's ready in one flush, and sends
//! one batch per destination ([`node`]). Recovery after AZ+1 runs from here: a node that sees
//! no leader for long enough reads the group's config record and drives a `Recoverer`.
//!
//! Design: docs/design/txlog-and-buckets.md §2 and §3, AZ safety §2, security §3.2;
//! the txlog part's spec, AC-13 to AC-18.

mod ciphers;
pub mod config;
pub mod host;
mod huge;
pub mod node;
pub mod seal;
pub mod wire;

pub use config::{ConfigClient, ConfigError};
pub use host::{
    Applied, Batch, CasOrigin, ConfigRequest, Dropped, Envelope, GroupId, Host, Settings,
    SubmitError,
};
pub use node::Node;
pub use seal::{Ciphers, SealError, Sealer, VERSION, sealed_len};
