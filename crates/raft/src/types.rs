//! The values a group exchanges and persists.

use std::collections::BTreeSet;
use std::sync::Arc;

use bytes::Bytes;

/// A voter's or learner's id, unique in the cell.
pub type NodeId = u64;
/// A Raft term.
pub type Term = u64;
/// A log index; the first entry is 1.
pub type Index = u64;
/// A configuration epoch: raised only by a recovery (AZ safety §2).
pub type Epoch = u64;

/// Who votes and who only follows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Membership {
    /// The voters, or the incoming voters while joint.
    pub voters: BTreeSet<NodeId>,
    /// The outgoing voters while joint; empty otherwise.
    pub outgoing: BTreeSet<NodeId>,
    /// Nodes that receive the log and never vote.
    pub learners: BTreeSet<NodeId>,
}

impl Membership {
    /// A configuration of `voters` alone.
    pub fn new(voters: impl IntoIterator<Item = NodeId>) -> Self {
        Self {
            voters: voters.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Whether a change is half done: commits need a majority of both sets.
    pub fn is_joint(&self) -> bool {
        !self.outgoing.is_empty()
    }

    /// Whether `id` votes in either set.
    pub fn is_voter(&self, id: NodeId) -> bool {
        self.voters.contains(&id) || self.outgoing.contains(&id)
    }

    /// Every node the leader replicates to, itself included.
    pub fn nodes(&self) -> BTreeSet<NodeId> {
        let mut all = self.voters.clone();
        all.extend(&self.outgoing);
        all.extend(&self.learners);
        all
    }

    /// Whether the nodes `yes` accepts form a quorum: a majority of the voters and, while
    /// joint, of the outgoing set too.
    pub fn is_quorum(&self, yes: impl Fn(NodeId) -> bool) -> bool {
        majority(&self.voters, &yes) && (self.outgoing.is_empty() || majority(&self.outgoing, &yes))
    }

    /// The highest index a quorum has reached, given each voter's `matched` index.
    pub fn quorum_index(&self, matched: impl Fn(NodeId) -> Index) -> Index {
        let a = quorum_of(&self.voters, &matched);
        if self.outgoing.is_empty() {
            a
        } else {
            a.min(quorum_of(&self.outgoing, &matched))
        }
    }
}

fn majority(set: &BTreeSet<NodeId>, yes: &impl Fn(NodeId) -> bool) -> bool {
    set.iter().filter(|&&n| yes(n)).count() > set.len() / 2
}

/// The most voters a configuration may have: quorums are counted in a fixed array.
pub const MAX_VOTERS: usize = 16;

fn quorum_of(set: &BTreeSet<NodeId>, matched: &impl Fn(NodeId) -> Index) -> Index {
    if set.is_empty() {
        return Index::MAX;
    }
    // Small sets (six voters): a fixed array, no allocation.
    let mut m = [0 as Index; MAX_VOTERS];
    let n = set.len().min(m.len());
    for (slot, &id) in m.iter_mut().zip(set.iter()) {
        *slot = matched(id);
    }
    let m = &mut m[..n];
    m.sort_unstable_by(|a, b| b.cmp(a));
    m[n / 2]
}

/// What an entry carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// Records for the state machine.
    Normal,
    /// The empty entry a new leader appends to commit its term.
    Noop,
    /// A configuration, in effect once applied.
    Config(Membership),
}

/// One log entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The term it was proposed in.
    pub term: Term,
    /// Its position.
    pub index: Index,
    /// What it carries.
    pub kind: EntryKind,
    /// The payload: records already sealed by the caller.
    pub data: Bytes,
}

impl Entry {
    /// The bytes it counts against the log's bounds.
    pub fn size(&self) -> usize {
        self.data.len() + 32
    }
}

/// What a voter persists besides its log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HardState {
    /// The current term.
    pub term: Term,
    /// Whom it voted for in `term`.
    pub vote: Option<NodeId>,
    /// The commit index it knows.
    pub commit: Index,
    /// The configuration epoch it operates under.
    pub epoch: Epoch,
    /// The epoch it promised to a recovery; it refuses anything older (rule 3).
    pub promised: Epoch,
    /// The recoverer its promise is bound to, and whether it adopted for it.
    pub promised_to: Option<(NodeId, bool)>,
    /// The configuration in effect.
    pub membership: Membership,
    /// The index whose configuration `membership` is; config entries at or below it are history.
    pub conf_index: Index,
}

/// The group's config record on the object store (OQ-50): every change is CASed here first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigRecord {
    /// The configuration epoch.
    pub epoch: Epoch,
    /// The highest epoch a recovery has claimed (OQ-50): the next one takes the epoch after it,
    /// whether or not the claim came to anything.
    pub claimed: Epoch,
    /// Raised by every write.
    pub seq: u64,
    /// The voters, or the incoming voters while joint.
    pub voters: BTreeSet<NodeId>,
    /// The outgoing voters while joint.
    pub outgoing: BTreeSet<NodeId>,
    /// The learners.
    pub learners: BTreeSet<NodeId>,
    /// The highest term the writer knew.
    pub term: Term,
}

impl ConfigRecord {
    /// The set recovery counts promises in: the outgoing set while joint, else the voters.
    pub fn quorum_set(&self) -> &BTreeSet<NodeId> {
        if self.outgoing.is_empty() {
            &self.voters
        } else {
            &self.outgoing
        }
    }

    /// The membership it names.
    pub fn membership(&self) -> Membership {
        Membership {
            voters: self.voters.clone(),
            outgoing: self.outgoing.clone(),
            learners: self.learners.clone(),
        }
    }
}

/// The fewest promises a recovery needs from a quorum set of `n`: enough to meet every
/// majority, and never fewer than three (AZ safety §2 rule 2, OQ-50).
pub fn min_recoverers(n: usize) -> usize {
    (n - n / 2).max(3)
}

/// Where a log begins that lost its first entries to the object store. The entry there is
/// committed: only what every replica may read from the store is dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// The last entry dropped.
    pub index: Index,
    /// Its term.
    pub term: Term,
    /// The configuration in effect as of `conf_index`.
    pub membership: Membership,
    /// Configurations in entries up to here are history.
    pub conf_index: Index,
}

/// A message between voters, or between a voter and a recoverer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// The sender.
    pub from: NodeId,
    /// The receiver.
    pub to: NodeId,
    /// The sender's term.
    pub term: Term,
    /// The sender's configuration epoch.
    pub epoch: Epoch,
    /// What it says.
    pub body: Body,
}

/// The kinds of message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Would you vote for me at `term`? Changes no state.
    PreVote {
        /// The candidate's last log term.
        last_term: Term,
        /// The candidate's last log index.
        last_index: Index,
    },
    /// The answer to a pre-vote.
    PreVoteResp {
        /// Granted.
        granted: bool,
    },
    /// Vote for me at `term`.
    Vote {
        /// The candidate's last log term.
        last_term: Term,
        /// The candidate's last log index.
        last_index: Index,
        /// Sent on a leader's request (`TimeoutNow`): ignores the leader lease.
        transfer: bool,
    },
    /// The answer to a vote.
    VoteResp {
        /// Granted.
        granted: bool,
    },
    /// Entries after `prev`, or a heartbeat when empty.
    Append {
        /// The index before the first entry.
        prev_index: Index,
        /// Its term.
        prev_term: Term,
        /// The entries.
        entries: Arc<[Entry]>,
        /// The leader's commit index.
        commit: Index,
        /// The leader's heartbeat round, echoed back for leases and ReadIndex.
        ctx: u64,
    },
    /// The answer to an append.
    AppendResp {
        /// The follower's log does not hold `prev`.
        reject: bool,
        /// On success, the last index now matched and persisted; on reject, a hint.
        index: Index,
        /// The heartbeat round it answers.
        ctx: u64,
    },
    /// The leader's log begins after an entry that the follower lacks: make yours begin there too,
    /// with nothing in it. What came before is in the object store.
    Reset {
        /// Where the log is to begin.
        base: Base,
        /// The leader's heartbeat round, as in an append.
        ctx: u64,
    },
    /// This voter takes nothing of its leader: it promised `epoch` to a recovery.
    Refused {
        /// The epoch promised.
        epoch: Epoch,
    },
    /// No recovery that claimed an epoch up to `through` can install any more: whoever promised one
    /// is free, and never promises it again.
    Release {
        /// The last such epoch.
        through: Epoch,
    },
    /// The recovery that installed this message's epoch won, and you adopted for it: be in that
    /// epoch, follow me.
    Admit {
        /// The configuration in effect.
        membership: Membership,
        /// The index it is of; config entries at or below it are history.
        conf_index: Index,
    },
    /// Campaign now, at the leader's request.
    TimeoutNow,
    /// Recovery: would you let the configuration of `epoch` be recovered? Changes no state.
    Ask {
        /// The epoch of the record the recovery starts from.
        epoch: Epoch,
    },
    /// Recovery: the answer to an ask, sent only by a voter that would.
    Willing {
        /// The epoch asked about.
        epoch: Epoch,
    },
    /// Recovery: promise to refuse every epoch below `epoch` and report your log.
    Promise {
        /// The epoch the recovery will install.
        epoch: Epoch,
    },
    /// Recovery: a survivor's persisted log, sent once its promise is durable.
    Report {
        /// The epoch promised.
        epoch: Epoch,
        /// Its last persisted entry's term.
        last_term: Term,
        /// Its last persisted index.
        last_index: Index,
        /// Its commit index.
        commit: Index,
    },
    /// Recovery: to the survivor with the chosen log, send it to each target.
    AdoptFrom {
        /// The epoch.
        epoch: Epoch,
        /// The chosen log's last term.
        last_term: Term,
        /// The chosen log's last index.
        last_index: Index,
        /// Each survivor and the index it is known to hold.
        targets: Vec<(NodeId, Index)>,
        /// The recoverer.
        recoverer: NodeId,
    },
    /// Recovery: make your log the chosen one.
    Adopt {
        /// The epoch.
        epoch: Epoch,
        /// The index before `entries`.
        prev_index: Index,
        /// Its term.
        prev_term: Term,
        /// The chosen log's entries after `prev_index`.
        entries: Vec<Entry>,
        /// The chosen log's last index; the log ends here.
        last_index: Index,
        /// The recoverer.
        recoverer: NodeId,
        /// Set if the sender's log begins at `prev_index`: a survivor that lacks that entry makes
        /// its own begin there, as with [`Body::Reset`].
        base: Option<Base>,
    },
    /// Recovery: the chosen log is persisted here.
    Adopted {
        /// The epoch.
        epoch: Epoch,
        /// The last index persisted.
        last_index: Index,
    },
    /// Recovery: this survivor cannot adopt (it lacks the entry before the chosen suffix).
    AdoptFailed {
        /// The epoch.
        epoch: Epoch,
    },
    /// Recovery: the CAS installed `voters` at `term`; `leader` leads.
    Install {
        /// The epoch.
        epoch: Epoch,
        /// The new voters.
        voters: Vec<NodeId>,
        /// The new leader.
        leader: NodeId,
        /// The new term.
        term: Term,
    },
    /// Recovery: installed.
    Installed {
        /// The epoch.
        epoch: Epoch,
    },
}

impl Body {
    /// Whether this is addressed to a recoverer rather than to a group member.
    pub fn is_for_recoverer(&self) -> bool {
        matches!(
            self,
            Body::Willing { .. }
                | Body::Report { .. }
                | Body::Adopted { .. }
                | Body::AdoptFailed { .. }
                | Body::Installed { .. }
        )
    }
}

/// A linearizable read that may now be served once the state machine has applied `index`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadState {
    /// The caller's id for the read.
    pub id: u64,
    /// Serve once applied reaches this.
    pub index: Index,
}

#[cfg(test)]
mod tests {
    use super::min_recoverers;

    #[test]
    fn a_recovery_needs_a_majority_and_never_fewer_than_three() {
        let got: Vec<usize> = (2..=9).map(min_recoverers).collect();
        assert_eq!(got, [3, 3, 3, 3, 3, 4, 4, 5]);
    }
}
