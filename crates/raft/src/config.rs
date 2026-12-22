//! A group's timings and bounds, in ticks and bytes.

use crate::types::NodeId;

/// How one voter runs. Times are in ticks of the caller's clock; OQ-35's values at a 10 ms
/// tick are [`Config::new`]'s.
#[derive(Clone, Debug)]
pub struct Config {
    /// This node.
    pub id: NodeId,
    /// The group, named in nothing but traces.
    pub group: u64,
    /// The shortest election timeout; each one is drawn over `[election, 2 × election)`.
    pub election_ticks: u64,
    /// Between heartbeats.
    pub heartbeat_ticks: u64,
    /// How long after a heartbeat's send a quorum's acknowledgement keeps the lease. Must be
    /// below `election_ticks × (1 − max drift rate)`.
    pub lease_ticks: u64,
    /// Pre-vote before a real election.
    pub pre_vote: bool,
    /// A leader steps down without a quorum's word for an election timeout, and voters ignore
    /// elections while they hear from a leader (the lease depends on it).
    pub check_quorum: bool,
    /// The most bytes of entries in one append message (`txlog.max_append_bytes`).
    pub max_append_bytes: usize,
    /// The most bytes of uncommitted entries a leader holds before refusing proposals
    /// (`txlog.max_uncommitted_bytes`).
    pub max_uncommitted_bytes: usize,
    /// Append messages in flight per follower.
    pub max_inflight: usize,
    /// The safety rules, each switchable only for planted failures.
    #[cfg(feature = "mutants")]
    pub rules: crate::Rules,
}

impl Config {
    /// OQ-35 at a 10 ms tick: election timeout over [1.05 s, 2.1 s), heartbeat 150 ms, lease
    /// 0.9 s; 1 MiB appends, 64 MiB uncommitted, 8 appends in flight.
    pub fn new(id: NodeId, group: u64) -> Self {
        Self {
            id,
            group,
            election_ticks: 105,
            heartbeat_ticks: 15,
            lease_ticks: 90,
            pre_vote: true,
            check_quorum: true,
            max_append_bytes: 1 << 20,
            max_uncommitted_bytes: 64 << 20,
            max_inflight: 8,
            #[cfg(feature = "mutants")]
            rules: crate::Rules::default(),
        }
    }

    /// Checks the timings against each other.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.heartbeat_ticks == 0 || self.heartbeat_ticks >= self.election_ticks {
            return Err("heartbeat must be shorter than the election timeout");
        }
        if self.lease_ticks >= self.election_ticks {
            return Err("the lease must end before any new leader can be elected");
        }
        if self.max_inflight == 0 || self.max_append_bytes == 0 {
            return Err("bounds must be positive");
        }
        Ok(())
    }
}

/// The rules a planted failure can turn off, mirroring `scripts/model-check.sh`'s mutants.
/// Only a build with the `mutants` feature can set them; every rule is on by default.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// A leader commits only an entry of its own term by counting (Raft §5.4.2).
    pub current_term_commit: bool,
    /// A promise refuses messages from older epochs and stops a promised leader.
    pub promise_fences: bool,
    /// A promise binds `adopt` and `install` to the recoverer it was made to.
    pub promise_binding: bool,
    /// A recovery claims its epoch in the config record before it asks for a promise; off,
    /// racing recoverers ask for promises of one epoch.
    pub claim_first: bool,
    /// Recovery needs max(3, n − ⌊n/2⌋) promises; off, it takes 2 (the model's mutant).
    pub min_three: bool,
    /// Every survivor persists the chosen log before the CAS; off, only the leader has it.
    pub adopt_chosen: bool,
    /// Recovery counts promises in the record's outgoing set while joint; off, the incoming.
    pub count_outgoing: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            current_term_commit: true,
            promise_fences: true,
            promise_binding: true,
            claim_first: true,
            min_three: true,
            adopt_chosen: true,
            count_outgoing: true,
        }
    }
}
