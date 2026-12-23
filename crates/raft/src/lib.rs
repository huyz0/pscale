//! The consensus core of a txlog group (OQ-10): Raft as a pure state machine, with pscale's
//! recovery after AZ+1 as first-class transitions (docs/design/az-safety-and-reliability.md
//! §2, `model/TxlogRecovery.tla`, OQ-50).
//!
//! No I/O, no clock, no threads: the caller feeds [`Raft::step`], [`Raft::tick`],
//! [`Raft::propose`], [`Raft::persisted`] and [`Raft::cas_done`], and carries out each
//! [`Ready`]. Randomness comes in as a seeded [`pscale_sim::Entropy`], so the simulator
//! replays a run exactly. [`Recoverer`] drives one recovery the same way.

mod config;
mod log;
mod raft;
mod recovery;
mod types;

pub use config::{Config, Rules};
pub use raft::{ProposeError, Raft, ReadError, Ready, Role};
pub use recovery::{GIVE_UP_RETRIES, Recoverer, RecoveryPhase};
pub use types::{
    Base, Body, ConfigRecord, Entry, EntryKind, Epoch, HardState, Index, MAX_VOTERS, Membership,
    Message, NodeId, ReadState, Term, min_recoverers,
};
