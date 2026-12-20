//! A quorum append: the commit path of one txlog group, reduced to its
//! timing and its counting.
//!
//! Node 0 leads. Every `interval` it appends an entry: it starts its own
//! durable write and sends the entry to every follower. A follower writes
//! it durably and acknowledges. The leader commits an entry once its own
//! write and `need - 1` followers' acknowledgements are in. There are no
//! terms and no elections: those are the TLA+ model's subject. What this
//! states is the commit rule the real txlog must keep, checked against the
//! world's own record of durable writes rather than against the leader's
//! bookkeeping.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::time::{Clock, SimTime};
use crate::world::{Actor, Ctx, NodeId};

/// Messages of the quorum append.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Leader to follower: make entry `idx` durable.
    Append {
        /// The entry.
        idx: u64,
    },
    /// Follower to leader: entry `idx` is durable here.
    Ack {
        /// The entry.
        idx: u64,
    },
}

/// One committed entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    /// The entry.
    pub idx: u64,
    /// When the leader appended it.
    pub appended: SimTime,
    /// When the leader counted its quorum.
    pub committed: SimTime,
}

/// A node of the quorum append.
#[derive(Debug, Clone)]
pub struct QuorumNode {
    voters: usize,
    need: usize,
    interval: Duration,
    writes: u64,
    next: u64,
    appended: BTreeMap<u64, SimTime>,
    acks: BTreeMap<u64, BTreeSet<NodeId>>,
    self_durable: BTreeSet<u64>,
    done: BTreeSet<u64>,
    commits: Vec<Commit>,
}

const LEADER: NodeId = 0;
const APPEND_TIMER: u64 = 1;

impl QuorumNode {
    /// A node of a group of `voters`, committing on `need` durable copies;
    /// the leader appends `writes` entries, one every `interval`.
    pub fn new(voters: usize, need: usize, interval: Duration, writes: u64) -> Self {
        assert!(
            need >= 1 && need <= voters,
            "need must be within 1..=voters"
        );
        Self {
            voters,
            need,
            interval,
            writes,
            next: 0,
            appended: BTreeMap::new(),
            acks: BTreeMap::new(),
            self_durable: BTreeSet::new(),
            done: BTreeSet::new(),
            commits: Vec::new(),
        }
    }

    /// The entries this node committed, in order; empty on a follower.
    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }

    /// Commits `idx` once the leader's own copy and `need - 1` followers'
    /// are durable, then drops its bookkeeping: only the commit is kept.
    fn try_commit(&mut self, idx: u64, now: SimTime) {
        let acked = self.acks.get(&idx).map_or(0, BTreeSet::len);
        if !self.done.contains(&idx) && self.self_durable.contains(&idx) && acked + 1 >= self.need {
            self.commits.push(Commit {
                idx,
                appended: self.appended[&idx],
                committed: now,
            });
            self.done.insert(idx);
            self.acks.remove(&idx);
            self.appended.remove(&idx);
            self.self_durable.remove(&idx);
        }
    }
}

impl Actor for QuorumNode {
    type Msg = Msg;

    fn on_start(&mut self, ctx: &mut Ctx<'_, Msg>) {
        if ctx.me() == LEADER && self.writes > 0 {
            ctx.set_timer(Duration::ZERO, APPEND_TIMER);
        }
    }

    fn on_message(&mut self, ctx: &mut Ctx<'_, Msg>, from: NodeId, msg: Msg) {
        match msg {
            Msg::Append { idx } => ctx.fsync(idx),
            Msg::Ack { idx } if self.done.contains(&idx) => {}
            Msg::Ack { idx } => {
                self.acks.entry(idx).or_default().insert(from);
                self.try_commit(idx, ctx.now());
            }
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx<'_, Msg>, _timer: u64) {
        let idx = self.next;
        self.next += 1;
        self.appended.insert(idx, ctx.now());
        ctx.fsync(idx);
        for to in (0..self.voters).filter(|&n| n != LEADER) {
            ctx.send(to, Msg::Append { idx });
        }
        if self.next < self.writes {
            ctx.set_timer(self.interval, APPEND_TIMER);
        }
    }

    fn on_durable(&mut self, ctx: &mut Ctx<'_, Msg>, token: u64) {
        if ctx.me() == LEADER {
            self.self_durable.insert(token);
            self.try_commit(token, ctx.now());
        } else {
            ctx.send(LEADER, Msg::Ack { idx: token });
        }
    }
}

/// The commit rule against the world's ground truth: every commit had at
/// least `need` distinct nodes' durable writes of its entry at or before its
/// commit time. Returns the first commit that did not. Linear in the durable
/// record per commit: a test-time oracle, not a hot path.
pub fn first_unsafe_commit(
    commits: &[Commit],
    durable: &[(SimTime, NodeId, u64)],
    need: usize,
) -> Option<Commit> {
    commits.iter().copied().find(|c| {
        let holders: BTreeSet<NodeId> = durable
            .iter()
            .filter(|(at, _, idx)| *idx == c.idx && *at <= c.committed)
            .map(|(_, node, _)| *node)
            .collect();
        holders.len() < need
    })
}
