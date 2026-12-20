//! pscale's one object-store client (architecture §4.1, layer 1).
//!
//! Every object-store request a node makes, to S3 or to GCS (OQ-47), goes through [`Blob`]: it is budgeted against the node's
//! steady and burst limits (OQ-34), metered per attempt by kind, bounded by a timeout, retried
//! with jittered backoff when the failure is transient, and, for GETs, hedged once slower than
//! the recent p95. Conditional writes (create only, or replace one [`Version`]) resolve a lost
//! response by reading the object back. [`Transport`] is the backend-neutral seam:
//! [`S3Config::connect`] and [`GcsConfig::connect`] give the real clients over one adapter,
//! [`StoreTransport`], [`MemStore`] the in-process fake with seeded faults, and [`conformance`]
//! holds them all to the same behaviour.

mod budget;
mod client;
pub mod conformance;
mod error;
mod gcs;
mod hedge;
mod mem;
mod meter;
mod real_time;
mod s3;
mod store;
mod timer;
mod transport;
mod types;

pub use budget::{Budget, BudgetSettings, ClassLimits};
pub use client::{Blob, BlobSettings};
pub use error::BlobError;
pub use gcs::GcsConfig;
pub use hedge::HedgeSettings;
pub use mem::{Faults, LIST_PAGE, MemStore};
pub use meter::{Meter, MeterSnapshot};
pub use real_time::TokioTimer;
pub use s3::S3Config;
pub use store::{StoreTransport, Versioning};
pub use timer::{Timer, VirtualTime, block_on};
pub use transport::{Attempt, Transport};
pub use types::{
    ByteRange, Got, Head, ListPage, MAX_KEY_LEN, ObjectKey, Op, Priority, PutCondition, Version,
};
