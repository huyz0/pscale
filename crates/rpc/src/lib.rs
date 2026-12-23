//! What the nodes of a cluster say to each other, and how.
//!
//! - [`Network`]: a node's connections to its peers. Each pair of nodes has two in each direction,
//!   so that what may not wait never does behind what is large.
//! - [`Network::message`]: one message, which may be lost: Raft's and the commit protocol's.
//! - [`Channel`]: messages both ways in order until either side is gone: a request and its answer,
//!   or a session that another node runs. Nothing on it is ever sent twice.
//! - [`Tls`]: both ends prove which node they are.
//!
//! The crate knows nothing of what it carries. Design: decision OQ-69.

mod channel;
mod conn;
mod drive;
mod frame;
mod greeting;
mod held;
mod network;
mod tls;

pub use channel::{Channel, Lost};
pub use frame::Malformed;
pub use network::{Accepted, Dial, Handler, Lane, Network, NodeId, Refusal, Settings, Stream};
pub use tls::{Tls, TlsError};
