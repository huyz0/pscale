//! SQL sessions over the stored catalog (decision OQ-57): the engine behind `pscale-wire`.
//!
//! [`Gateway`] is a node's [`Service`](pscale_wire::Service) and [`Session`] one client's. A
//! statement runs in the session's transaction block: it is planned with the catalog that its
//! view sees, a query is read a batch at a time as the client takes its rows, and a write takes
//! its table's lock, then its rows' locks, and keeps every index entry with its row.

mod block;
mod command;
mod dml;
mod error;
mod guc;
mod options;
mod params;
mod rows;
mod run;
mod service;
mod session;
mod source;
mod stop;

pub use service::{Gateway, Settings};
pub use session::{Portal, Session, Statement};
pub use stop::Deadlines;
