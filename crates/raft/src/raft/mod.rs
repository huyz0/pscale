//! One voter of one group: Raft with pre-vote, check-quorum, joint consensus, learners, leader
//! transfer, ReadIndex and leases, and the recovery of AZ safety §2.
//!
//! Each handler names the `model/TxlogRecovery.tla` action it implements, where there is one.
//! The model makes an election, a log copy and each recovery phase atomic; here they are
//! message exchanges, and the simulator checks the model's invariants after every event.

mod base;
mod client;
mod conf;
mod elect;
mod output;
mod recover;
mod replicate;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use bytes::Bytes;
use pscale_sim::Entropy;

use crate::config::Config;
use crate::log::RaftLog;
use crate::types::{
    Base, Body, ConfigRecord, Entry, EntryKind, Epoch, HardState, Index, MAX_VOTERS, Membership,
    Message, NodeId, ReadState, Term,
};

/// What a voter is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Following a leader, or waiting for one.
    Follower,
    /// Asking whether it could win, without raising its term.
    PreCandidate,
    /// Campaigning.
    Candidate,
    /// Leading its term.
    Leader,
}

/// Why a proposal, a membership change or a transfer was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposeError {
    /// Not the leader; the leader, if known.
    NotLeader(Option<NodeId>),
    /// A leader transfer is running.
    Transferring,
    /// The uncommitted log is at `max_uncommitted_bytes`: back off (SQLSTATE 53000 class).
    Backpressure,
    /// A membership change is already running.
    ChangeInProgress,
    /// A leader installed by recovery waits one lease before it serves (AZ safety §2).
    Starting,
    /// The request names a node that cannot take that role.
    Invalid,
}

/// Why a read was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// Not the leader.
    NotLeader(Option<NodeId>),
    /// The lease does not hold now; use ReadIndex.
    NoLease,
}

/// What the caller must do after any input, in this order: truncate the log after
/// `truncate_after` and append `entries`, `hard_state` and `commit` to storage, as one write; send `messages` now;
/// once this persistence and every earlier one are durable, report [`Raft::persisted`] and send
/// `persisted_messages`; apply `committed`; CAS `cas`; serve `reads` once applied.
#[derive(Debug, Default)]
pub struct Ready {
    /// The hard state to persist, when anything but the commit index changed.
    pub hard_state: Option<HardState>,
    /// The commit index to persist, when only it changed (most readies: it saves rewriting
    /// the membership per window). A driver may write it with any later persistence: a restart
    /// that finds an older one commits the rest again through the next leader.
    pub commit: Option<Index>,
    /// Drop the whole log first, persisted or not, and what was applied of it: it begins anew
    /// after this entry, whose index and term these are, and the state machine is what the object
    /// store has. As one write with the rest, `hard_state` among it.
    pub reset: Option<(Index, Term)>,
    /// Drop every persisted entry after this index before appending.
    pub truncate_after: Option<Index>,
    /// Entries to persist; the first may overwrite a persisted index.
    pub entries: Vec<Entry>,
    /// Messages to send now.
    pub messages: Vec<Message>,
    /// Messages to send once this and every earlier persistence is durable.
    pub persisted_messages: Vec<Message>,
    /// Entries now committed, in order, to apply.
    pub committed: Vec<Entry>,
    /// A config record to CAS before the change proceeds; answer with [`Raft::cas_done`].
    pub cas: Option<ConfigRecord>,
    /// Reads that may be served once the state machine has applied their index.
    pub reads: Vec<ReadState>,
    /// Reads that will never be served here (leadership lost).
    pub failed_reads: Vec<u64>,
    /// Followers behind the purge point that were told to begin anew ([`Body::Reset`]).
    pub behind: Vec<NodeId>,
}

impl Ready {
    /// Whether there is nothing to do.
    pub fn is_empty(&self) -> bool {
        self.hard_state.is_none()
            && self.commit.is_none()
            && self.reset.is_none()
            && self.truncate_after.is_none()
            && self.entries.is_empty()
            && self.messages.is_empty()
            && self.persisted_messages.is_empty()
            && self.committed.is_empty()
            && self.cas.is_none()
            && self.reads.is_empty()
            && self.failed_reads.is_empty()
            && self.behind.is_empty()
    }

    /// Whether anything must reach the disk.
    pub fn must_persist(&self) -> bool {
        self.hard_state.is_some()
            || self.commit.is_some()
            || self.reset.is_some()
            || self.truncate_after.is_some()
            || !self.entries.is_empty()
    }

    /// The last entry to persist, to report to [`Raft::persisted`] once durable.
    pub fn last_entry(&self) -> Option<(Term, Index)> {
        self.entries.last().map(|e| (e.term, e.index))
    }
}

#[derive(Debug, Clone)]
struct Progress {
    matched: Index,
    next: Index,
    probing: bool,
    probe_sent: bool,
    inflight: VecDeque<Index>,
    active: bool,
    /// The same for the election timeout before.
    was_active: bool,
    acked_ctx: u64,
    /// The commit index an append told it.
    told: Index,
}

impl Progress {
    fn new(next: Index) -> Self {
        Self {
            matched: 0,
            next,
            probing: true,
            probe_sent: false,
            inflight: VecDeque::new(),
            active: false,
            was_active: false,
            acked_ctx: 0,
            told: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingRead {
    id: u64,
    index: Index,
    ctx: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfStep {
    /// A learner-only change: one CAS, one entry.
    Single,
    /// Entering joint.
    Enter,
    /// Leaving joint.
    Leave,
    /// No change: the record is written to end the recoveries that claimed up to this epoch.
    Release(Epoch),
}

/// One voter's consensus state. See the crate docs for the contract.
#[derive(Debug)]
pub struct Raft {
    cfg: Config,
    rng: Entropy,
    now: u64,

    term: Term,
    vote: Option<NodeId>,
    commit: Index,
    applied: Index,
    epoch: Epoch,
    promised: Epoch,
    promised_to: Option<(NodeId, bool)>,
    membership: Membership,
    conf_index: Index,
    hs_dirty: bool,
    /// The commit index moved and nothing else in the hard state did.
    commit_dirty: bool,
    /// A follower may not have been told of the commit index yet.
    untold: bool,

    role: Role,
    leader: Option<NodeId>,
    log: RaftLog,
    election_elapsed: u64,
    heartbeat_elapsed: u64,
    timeout: u64,
    votes: BTreeMap<NodeId, bool>,

    progress: BTreeMap<NodeId, Progress>,
    uncommitted: usize,
    ctx: u64,
    ctx_sent: VecDeque<(u64, u64)>,
    lease_until: u64,
    /// A `TimeoutNow` went out this term: no lease until the next leadership.
    lease_void: bool,
    /// Until this tick a restarted voter refuses votes as if in a lease: it may have
    /// acknowledged a heartbeat that a leader's lease rests on.
    restart_lease_until: u64,
    read_blocked_until: u64,
    reads_pending: Vec<PendingRead>,
    reads_waiting_commit: Vec<u64>,
    transfer: Option<(NodeId, u64, bool)>,
    conf_step: Option<(ConfStep, Membership)>,
    /// Recoveries that claimed up to here can install nothing: this leader wrote the record since.
    released: Epoch,
    /// No write that frees a voter before this tick: the last one failed.
    release_after: u64,
    pending_conf: Index,

    out_msgs: Vec<Message>,
    out_persisted: Vec<Message>,
    out_cas: Option<ConfigRecord>,
    out_reads: Vec<ReadState>,
    out_failed: Vec<u64>,
    out_behind: BTreeSet<NodeId>,
    out_reset: Option<(Index, Term)>,
    pending_report: Option<NodeId>,
    /// The last append slice built, shared by every follower at the same position.
    append_cache: Option<(Index, Index, Arc<[Entry]>)>,
    /// One empty slice, shared by every heartbeat.
    no_entries: Arc<[Entry]>,
    /// Buffers of a recycled [`Ready`], reused by the next one.
    spare: Ready,
    /// Scratch list of peers for a broadcast.
    peers: Vec<NodeId>,
}

impl Raft {
    /// A voter starting from persisted state: `hard_state` and the log `entries` after `base`,
    /// whose term is `base_term`. A new group passes a default hard state with its membership.
    pub fn restore(
        cfg: Config,
        hard_state: HardState,
        base: Index,
        base_term: Term,
        entries: Vec<Entry>,
        rng: Entropy,
    ) -> Result<Self, &'static str> {
        cfg.validate()?;
        let m = &hard_state.membership;
        if m.voters.len() > MAX_VOTERS || m.outgoing.len() > MAX_VOTERS {
            return Err("more voters than MAX_VOTERS");
        }
        let log = RaftLog::restored(base, base_term, entries);
        let commit = hard_state.commit.min(log.last()).max(base);
        let mut r = Self {
            cfg,
            rng,
            now: 0,
            term: hard_state.term,
            vote: hard_state.vote,
            commit: base,
            applied: base,
            epoch: hard_state.epoch,
            promised: hard_state.promised.max(hard_state.epoch),
            promised_to: hard_state.promised_to,
            membership: hard_state.membership,
            conf_index: hard_state.conf_index,
            hs_dirty: false,
            commit_dirty: false,
            untold: false,
            role: Role::Follower,
            leader: None,
            log,
            election_elapsed: 0,
            heartbeat_elapsed: 0,
            timeout: 0,
            votes: BTreeMap::new(),
            progress: BTreeMap::new(),
            uncommitted: 0,
            ctx: 0,
            ctx_sent: VecDeque::new(),
            lease_until: 0,
            lease_void: false,
            restart_lease_until: 0,
            read_blocked_until: 0,
            reads_pending: Vec::new(),
            reads_waiting_commit: Vec::new(),
            transfer: None,
            conf_step: None,
            released: 0,
            release_after: 0,
            pending_conf: 0,
            out_msgs: Vec::new(),
            out_persisted: Vec::new(),
            out_cas: None,
            out_reads: Vec::new(),
            out_failed: Vec::new(),
            out_behind: BTreeSet::new(),
            out_reset: None,
            pending_report: None,
            append_cache: None,
            no_entries: Arc::from([]),
            spare: Ready::default(),
            peers: Vec::new(),
        };
        r.advance_commit(commit);
        r.hs_dirty = false;
        r.commit_dirty = false;
        r.restart_lease_until = r.cfg.election_ticks;
        r.randomize_timeout();
        Ok(r)
    }

    /// A new voter of a new group with `membership` at `epoch`.
    pub fn new(
        cfg: Config,
        membership: Membership,
        epoch: Epoch,
        rng: Entropy,
    ) -> Result<Self, &'static str> {
        let hs = HardState {
            epoch,
            promised: epoch,
            membership,
            ..HardState::default()
        };
        Self::restore(cfg, hs, 0, 0, Vec::new(), rng)
    }

    // ---- accessors --------------------------------------------------------------------

    /// This node.
    pub fn id(&self) -> NodeId {
        self.cfg.id
    }
    /// The current term.
    pub fn term(&self) -> Term {
        self.term
    }
    /// The role.
    pub fn role(&self) -> Role {
        self.role
    }
    /// The leader it knows, if any.
    pub fn leader(&self) -> Option<NodeId> {
        self.leader
    }
    /// The configuration epoch.
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }
    /// The epoch promised to a recovery.
    pub fn promised(&self) -> Epoch {
        self.promised
    }
    /// The configuration in effect.
    pub fn membership(&self) -> &Membership {
        &self.membership
    }
    /// The commit index.
    pub fn commit(&self) -> Index {
        self.commit
    }
    /// The last index in the log.
    pub fn last_index(&self) -> Index {
        self.log.last()
    }
    /// The first index still held.
    pub fn first_index(&self) -> Index {
        self.log.first()
    }
    /// The last index known persisted here.
    pub fn stable_index(&self) -> Index {
        self.log.stable
    }
    /// The term of the entry at `index`, if held.
    pub fn term_at(&self, index: Index) -> Option<Term> {
        self.log.term(index)
    }
    /// Bytes of the entries in `lo..=hi` that are held.
    pub fn bytes(&self, lo: Index, hi: Index) -> usize {
        self.log.bytes(lo, hi)
    }
    /// The entry at `index`, if held.
    pub fn entry(&self, index: Index) -> Option<&Entry> {
        self.log.entry(index)
    }
    /// Bytes of uncommitted entries a leader holds.
    pub fn uncommitted_bytes(&self) -> usize {
        self.uncommitted
    }
    /// The ticks seen.
    pub fn now(&self) -> u64 {
        self.now
    }
    /// A follower's matched index, as the leader knows it.
    pub fn matched(&self, id: NodeId) -> Option<Index> {
        if id == self.cfg.id {
            return Some(self.log.stable);
        }
        self.progress.get(&id).map(|p| p.matched)
    }
    /// Whether this leader heard from `id` in the current election timeout or the one before.
    pub fn answers(&self, id: NodeId) -> bool {
        let p = self.progress.get(&id);
        self.role == Role::Leader && p.is_some_and(|p| p.active || p.was_active)
    }
    /// Whether a lease read would be served now.
    pub fn has_lease(&self) -> bool {
        self.role == Role::Leader
            && self.now < self.lease_until
            && !self.lease_void
            && self.now >= self.read_blocked_until
            && self.transfer.is_none()
            && self.committed_in_term()
    }

    /// Whether a follower heard from its leader within an election timeout.
    fn hears_leader(&self) -> bool {
        self.leader.is_some() && self.election_elapsed < self.cfg.election_ticks
    }

    /// Whether this node neither leads nor heard from a leader within an election timeout:
    /// what a node counts before it starts a recovery.
    pub fn without_leader(&self) -> bool {
        self.role != Role::Leader && !self.hears_leader()
    }

    fn promotable(&self) -> bool {
        self.membership.is_voter(self.cfg.id) && !self.is_bound()
    }

    /// The highest value a quorum of every voter set has reached: `mine` for this voter,
    /// `get` of its progress for the others (0 when unknown).
    fn quorum_by(&self, mine: Index, get: impl Fn(&Progress) -> Index) -> Index {
        let me = self.cfg.id;
        self.membership.quorum_index(|n| {
            if n == me {
                mine
            } else {
                self.progress.get(&n).map_or(0, &get)
            }
        })
    }

    fn committed_in_term(&self) -> bool {
        self.log.term(self.commit) == Some(self.term)
    }

    #[cfg(feature = "mutants")]
    fn rules(&self) -> crate::Rules {
        self.cfg.rules
    }

    #[cfg(not(feature = "mutants"))]
    fn rules(&self) -> crate::Rules {
        crate::Rules::default()
    }

    /// The hard state as it stands.
    pub fn hard_state(&self) -> HardState {
        HardState {
            term: self.term,
            vote: self.vote,
            commit: self.commit,
            epoch: self.epoch,
            promised: self.promised,
            promised_to: self.promised_to,
            membership: self.membership.clone(),
            conf_index: self.conf_index,
        }
    }
}
