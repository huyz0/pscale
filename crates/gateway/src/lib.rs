//! SQL sessions over the stored catalog (decision OQ-57): the engine behind `pscale-wire`.
//!
//! [`Gateway`] is a node's [`Service`](pscale_wire::Service) and [`Session`] one client's. A
//! statement runs in the session's transaction block: it is planned with the catalog that its
//! view sees, a query is read a batch at a time as the client takes its rows, and a write takes
//! its table's lock, then its rows' locks, and keeps every index entry with its row.

mod advice;
mod ahead;
mod alter;
mod answer;
mod arrays;
mod bits;
mod block;
mod bytes;
mod command;
mod copy;
mod cursor;
mod databases;
mod dml;
mod error;
mod explain;
mod filled;
mod foreign;
mod foresee;
mod fragments;
mod guc;
mod host;
mod idle;
mod locks;
mod maintain;
mod named;
mod nets;
mod opened;
mod options;
mod pace;
mod params;
mod planning;
mod portal;
mod rows;
mod run;
mod search;
mod see;
mod sequences;
mod service;
mod session;
mod shares;
mod source;
mod stop;
mod vectors;
mod view;
mod with;
mod written;

pub use databases::{Asked, DIRECTORY, Databases, Elsewhere, Wanted};
pub use fragments::Ran;
pub use options::wants_direct;
pub use portal::{Portal, Statement};
pub use search::{Definitions, Searches};
pub use service::{Gateway, Settings};
pub use session::Session;
pub use stop::Deadlines;
