//! What a node exchanges with its runtime: the [`Host`] it calls, the requests and results it
//! passes, and its settings.

use pscale_blob::Version;
use pscale_logstore::Options;
use pscale_raft::{Config, ConfigRecord, Index, Message, NodeId, ProposeError, Recoverer, Term};

use crate::seal::SealError;

/// A group's id.
pub type GroupId = u64;

/// One Raft message of one group; a [`Batch`] carries every group's for one destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// The group.
    pub group: GroupId,
    /// The message.
    pub msg: Message,
}

/// The messages of one call for one destination.
pub type Batch = Vec<Envelope>;

/// Who asked for a config-record CAS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CasOrigin {
    /// The group's leader in `term`, for a membership change.
    Leader(Term),
    /// This node's recovery, by the number of the question: an answer to an earlier one, or to a
    /// recovery dropped since, says nothing about this one.
    Recoverer(u64),
}

/// A request to the config store, answered through [`Node::config_read`](crate::Node::config_read) or
/// [`Node::cas_done`](crate::Node::cas_done).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigRequest {
    /// Read the group's record (a recovery starts).
    Read {
        /// The group.
        group: GroupId,
    },
    /// Replace the record if it is still at `expected`.
    Cas {
        /// The group.
        group: GroupId,
        /// Who asked.
        origin: CasOrigin,
        /// The version read; `None` when no record was read yet.
        expected: Option<Version>,
        /// The new record.
        record: ConfigRecord,
    },
}

/// One committed record, applied in log order.
#[derive(Debug)]
pub struct Applied<'a> {
    /// The group.
    pub group: GroupId,
    /// The entry's term.
    pub term: Term,
    /// The entry's index.
    pub index: Index,
    /// The record's position in the entry.
    pub ordinal: u32,
    /// The record's database.
    pub db: u64,
    /// The plaintext.
    pub data: &'a [u8],
}

/// What a node needs from its runtime.
pub trait Host {
    /// Sends `batch` to `to`.
    fn send(&mut self, to: NodeId, batch: Batch);
    /// A flush was written: call [`Node::synced`](crate::Node::synced) once it is durable.
    fn sync(&mut self);
    /// The next committed entry of a group, whatever it holds: a new leader's empty one too.
    /// Told before its records are applied.
    fn entry(&mut self, group: GroupId, term: Term, index: Index) {
        let _ = (group, term, index);
    }
    /// The group's log begins anew at a later entry: this node was away for so long that the others
    /// dropped what it lacks. What was applied here is void; the object store has all that came
    /// before, and what follows is told as after a restart.
    fn reset(&mut self, group: GroupId);
    /// The entry (`term`, `index`) of one record that this node was given with
    /// [`Node::submit_with`](crate::Node::submit_with) committed: whether that is all there is to do,
    /// instead of [`Host::apply`]. The node has no plaintext of a large one any more, and opens the entry if
    /// it is told no.
    fn committed(&mut self, group: GroupId, term: Term, index: Index) -> bool {
        let _ = (group, term, index);
        false
    }
    /// A committed record, in log order per group.
    fn apply(&mut self, a: Applied<'_>);
    /// A window was proposed as entry (`term`, `index`); its records are acknowledged once
    /// applied, or [`Dropped::Overwritten`] if another entry commits at `index`.
    fn proposed(&mut self, group: GroupId, window: u64, term: Term, index: Index);
    /// A window's records will never commit: it was not proposed, or its entry was
    /// overwritten.
    fn dropped(&mut self, group: GroupId, window: u64, why: Dropped);
    /// A request to the config store.
    fn config(&mut self, req: ConfigRequest);
    /// A committed entry failed to open: the group stops here.
    fn fault(&mut self, group: GroupId, index: Index, err: SealError);
    /// Committed entry `index` held records of database `db`, whose key is revoked: they were
    /// skipped and the group goes on. The database's state here now lacks them, so it must be
    /// rebuilt from the object store before it is served again (its pages are revoked too).
    fn parked(&mut self, group: GroupId, index: Index, db: u64);
    /// A membership change asked for before the record was read could not start.
    fn change_refused(&mut self, group: GroupId, why: ProposeError);
}

/// Why a window is over without its place in the log becoming known to have committed here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// Raft refused it: not the leader, a transfer, a full log.
    Propose(ProposeError),
    /// A key was revoked before the window closed.
    Seal(SealError),
    /// Proposed, then replaced by a later leader's entry at its index: nothing of it commits. Or the
    /// log began anew ([`Host::reset`]), and what it held may have committed.
    Overwritten,
}

/// How a node runs.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The Raft timings and bounds; `id` and `group` are set per group.
    pub raft: Config,
    /// A window closes at this many bytes of records (`txlog.window_bytes`, 256 KiB).
    pub window_bytes: usize,
    /// The most bytes of the log that are kept for a member that lacks them, once the object store
    /// has them (`txlog.retained_bytes`, 64 MiB): the log is in memory.
    pub retained_bytes: usize,
    /// Ticks without a leader before this node starts a recovery.
    pub recover_after_ticks: u64,
    /// The recoverer's gather window, in ticks.
    pub gather_ticks: u64,
    /// The recoverer's resend interval, in ticks.
    pub retry_ticks: u64,
    /// The log store's options.
    pub store: Options,
    /// Builds a recovery: `Recoverer::new`, or one with a rule switched off in a test.
    pub recoverer: fn(NodeId, ConfigRecord, u64, u64) -> Recoverer,
}

impl Settings {
    /// OQ-35's timings at a 10 ms tick, a 256 KiB window, recovery after 10 s without a
    /// leader (`txlog.recovery_timeout`, OQ-50).
    pub fn new() -> Self {
        Self {
            raft: Config::new(0, 0),
            window_bytes: 256 << 10,
            retained_bytes: 64 << 20,
            recover_after_ticks: 1000,
            gather_ticks: 20,
            retry_ticks: 30,
            store: Options::default(),
            recoverer: Recoverer::new,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a record was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// No such group on this node.
    NoGroup,
    /// Not the leader; the leader, if known.
    NotLeader(Option<NodeId>),
    /// The database has no key.
    NoKey(u64),
}
