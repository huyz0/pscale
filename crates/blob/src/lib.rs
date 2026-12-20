//! pscale's one object-store client (architecture §4.1, layer 1).
//!
//! Every S3 request a node makes goes through [`Blob`]: it is budgeted against the node's
//! steady and burst limits (OQ-34), metered per attempt by kind, bounded by a timeout, retried
//! with jittered backoff when the failure is transient, and, for GETs, hedged once slower than
//! the recent p95. Conditional writes (`If-None-Match: *`, `If-Match`) resolve a lost response
//! by reading the object back. [`Transport`] is the seam: [`S3Config::connect`] gives the real
//! client, [`MemStore`] the in-process fake with seeded faults, and [`conformance`] holds both
//! to the same S3 behaviour.

mod budget;
mod client;
pub mod conformance;
mod error;
mod hedge;
mod mem;
mod meter;
mod real_time;
mod s3;
mod timer;
mod transport;
mod types;

pub use budget::{Budget, BudgetSettings, ClassLimits};
pub use client::{Blob, BlobSettings};
pub use error::BlobError;
pub use hedge::HedgeSettings;
pub use mem::{Faults, LIST_PAGE, MemStore};
pub use meter::{Meter, MeterSnapshot};
pub use real_time::TokioTimer;
pub use s3::{S3Config, StoreTransport};
pub use timer::{Timer, VirtualTime, block_on};
pub use transport::{Attempt, Transport};
pub use types::{
    ByteRange, ETag, Got, Head, ListPage, MAX_KEY_LEN, ObjectKey, Op, Priority, PutCondition,
};
