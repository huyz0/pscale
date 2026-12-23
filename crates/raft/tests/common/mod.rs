//! A seeded cluster harness for `pscale-raft`: a network that loses, duplicates and reorders,
//! partitions, disks whose writes become durable in order, crashes that keep only durable
//! state, and an oracle of everything a leader acknowledged.

#![allow(dead_code)]

mod disk;
mod drive;
mod faults;
mod oracle;
mod recover;
#[allow(unused_imports)]
pub use recover::{claim, claimed};

#[allow(unused_imports)]
pub use disk::Disk;
#[allow(unused_imports)]
pub use drive::{deliver_only, set};

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bytes::Bytes;
use disk::Write;
use pscale_raft::{
    Body, Config, ConfigRecord, Entry, HardState, Index, Membership, Message, NodeId, Raft, Ready,
    Recoverer, Role, Term,
};
use pscale_sim::Entropy;

pub struct Node {
    pub raft: Option<Raft>,
    pub disk: Disk,
    writes: VecDeque<Write>,
    pub applied: Vec<Entry>,
}

/// Knobs of a run.
#[derive(Clone, Debug)]
pub struct Faults {
    pub loss: f64,
    pub duplicate: f64,
    pub crash: f64,
    pub partition: f64,
    /// Dropping what a node knows to be committed, as if the object store had it.
    pub purge: f64,
}

impl Faults {
    pub fn none() -> Self {
        Self {
            loss: 0.0,
            duplicate: 0.0,
            crash: 0.0,
            partition: 0.0,
            purge: 0.0,
        }
    }
    pub fn all() -> Self {
        Self {
            loss: 0.05,
            duplicate: 0.03,
            crash: 0.002,
            partition: 0.002,
            purge: 0.0,
        }
    }
    /// All of them, over logs that lose their first entries.
    pub fn purging() -> Self {
        Self {
            purge: 0.005,
            ..Self::all()
        }
    }
}

pub struct Cluster {
    pub nodes: BTreeMap<NodeId, Node>,
    pub net: Vec<Message>,
    pub rng: Entropy,
    pub faults: Faults,
    pub cut: BTreeSet<(NodeId, NodeId)>,
    /// Every entry a leader committed: (index) -> (term, data).
    pub acked: BTreeMap<Index, (Term, Bytes)>,
    /// The term of the leader that first committed each index.
    pub acked_in: BTreeMap<Index, Term>,
    /// term -> leader.
    pub leaders: BTreeMap<Term, NodeId>,
    pub cfg: fn(NodeId) -> Config,
    pub proposals: u64,
    /// The config record on the object store.
    pub record: ConfigRecord,
    /// CASes the record saw: (writer, accepted).
    pub cas_log: Vec<(NodeId, bool)>,
    /// Recoverers, by id (ids above the voters').
    pub recoverers: BTreeMap<NodeId, Recoverer>,
    /// Reads every node said may be served.
    pub reads: Vec<(NodeId, u64)>,
    /// Reads the sweep issued: (node, id) -> the highest index acknowledged before it.
    pub read_floor: BTreeMap<(NodeId, u64), Index>,
    /// Refuse the next this many leader CASes, as another writer would.
    pub refuse_cas: usize,
    /// Logs that began anew.
    pub resets: usize,
    events: u64,
}

pub fn default_cfg(id: NodeId) -> Config {
    let mut c = Config::new(id, 1);
    c.election_ticks = 20;
    c.heartbeat_ticks = 3;
    c.lease_ticks = 15;
    c
}

/// Without check-quorum a node cannot tell a live leader, so it takes every promise: for
/// scenarios that drive a recovery while a leader may still be heard.
pub fn no_check_quorum(id: NodeId) -> Config {
    let mut c = default_cfg(id);
    c.check_quorum = false;
    c
}

impl Cluster {
    pub fn new(n: u64, seed: u64, faults: Faults) -> Self {
        Self::with_cfg(n, seed, faults, default_cfg)
    }

    pub fn with_cfg(n: u64, seed: u64, faults: Faults, cfg: fn(NodeId) -> Config) -> Self {
        Self::with_voters(n, n, seed, faults, cfg)
    }

    /// Nodes 1 to `n`, of which 1 to `voters` are the group's voters; the rest stand by.
    pub fn with_voters(
        n: u64,
        voters: u64,
        seed: u64,
        faults: Faults,
        cfg: fn(NodeId) -> Config,
    ) -> Self {
        let mut rng = Entropy::new(seed);
        let membership = Membership::new(1..=voters);
        let mut nodes = BTreeMap::new();
        for id in 1..=n {
            let raft = Raft::new(cfg(id), membership.clone(), 0, rng.fork()).unwrap();
            let disk = Disk {
                hs: raft.hard_state(),
                ..Disk::default()
            };
            nodes.insert(
                id,
                Node {
                    raft: Some(raft),
                    disk,
                    writes: VecDeque::new(),
                    applied: Vec::new(),
                },
            );
        }
        Self {
            nodes,
            net: Vec::new(),
            rng,
            faults,
            cut: BTreeSet::new(),
            acked: BTreeMap::new(),
            acked_in: BTreeMap::new(),
            leaders: BTreeMap::new(),
            cfg,
            proposals: 0,
            record: ConfigRecord {
                voters: (1..=voters).collect(),
                ..ConfigRecord::default()
            },
            cas_log: Vec::new(),
            recoverers: BTreeMap::new(),
            reads: Vec::new(),
            read_floor: BTreeMap::new(),
            refuse_cas: 0,
            resets: 0,
            events: 0,
        }
    }

    pub fn raft(&self, id: NodeId) -> &Raft {
        self.nodes[&id].raft.as_ref().expect("up")
    }

    pub fn raft_mut(&mut self, id: NodeId) -> &mut Raft {
        self.nodes.get_mut(&id).unwrap().raft.as_mut().expect("up")
    }

    pub fn leader(&self) -> Option<NodeId> {
        // The leader of the highest term among live leaders.
        self.nodes
            .iter()
            .filter_map(|(id, n)| n.raft.as_ref().map(|r| (id, r)))
            .filter(|(_, r)| r.role() == Role::Leader)
            .max_by_key(|(_, r)| r.term())
            .map(|(id, _)| *id)
    }

    /// Drains every node's ready into its disk queue and the network.
    pub fn flush_ready(&mut self) {
        self.drain_recoverers();
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in ids {
            loop {
                let node = self.nodes.get_mut(&id).unwrap();
                let Some(raft) = node.raft.as_mut() else {
                    break;
                };
                // `has_ready` is exact: true exactly when a ready would carry something.
                let expected = raft.has_ready();
                let rd = raft.ready();
                assert_eq!(
                    expected,
                    !rd.is_empty(),
                    "node {id}: has_ready was {expected}"
                );
                // The commit index alone is written only when the hard state is not.
                assert!(rd.hard_state.is_none() || rd.commit.is_none());
                if rd.is_empty() {
                    raft.recycle(rd);
                    break;
                }
                self.handle(id, rd);
            }
        }
    }

    fn handle(&mut self, id: NodeId, mut rd: Ready) {
        let node = self.nodes.get_mut(&id).unwrap();
        let raft = node.raft.as_ref().unwrap();
        if raft.role() == Role::Leader {
            let t = raft.term();
            if let Some(&other) = self.leaders.get(&t) {
                assert_eq!(other, id, "two leaders in term {t}");
            }
            self.leaders.insert(t, id);
        }
        // Commit is learned through Ready; record what a leader committed as acknowledged.
        if raft.role() == Role::Leader {
            let lt = raft.term();
            for e in &rd.committed {
                self.acked_in.entry(e.index).or_insert(lt);
                let prev = self.acked.insert(e.index, (e.term, e.data.clone()));
                if let Some(p) = prev {
                    assert_eq!(p, (e.term, e.data.clone()), "two commits at {}", e.index);
                }
            }
        }
        for e in &rd.committed {
            if let Some(prev) = node.applied.iter().find(|a| a.index == e.index) {
                assert_eq!(
                    (prev.term, &prev.data),
                    (e.term, &e.data),
                    "node {id} applied two entries at {}",
                    e.index
                );
            } else {
                node.applied.push(e.clone());
            }
        }
        self.net.append(&mut rd.messages);
        for r in &rd.reads {
            if let Some(&floor) = self.read_floor.get(&(id, r.id)) {
                assert!(
                    r.index >= floor,
                    "node {id} served read {} at {} below the acknowledged {floor}",
                    r.id,
                    r.index
                );
            }
        }
        self.reads.extend(rd.reads.iter().map(|r| (id, r.id)));
        if let Some(mut rec) = rd.cas.take() {
            let term = rec.term;
            // A leader's CAS: accepted while the record is at its epoch and term.
            let ok = rec.epoch == self.record.epoch
                && rec.term >= self.record.term
                && self.refuse_cas == 0;
            self.refuse_cas = self.refuse_cas.saturating_sub(1);
            if ok {
                rec.seq = self.record.seq + 1;
                rec.claimed = self.record.claimed;
                self.record = rec;
            }
            self.cas_log.push((id, ok));
            node.raft.as_mut().unwrap().cas_done(term, ok);
        }
        if rd.reset.is_some() {
            self.resets += 1;
        }
        let w = Write {
            purge: None,
            reset: rd.reset,
            truncate: rd.truncate_after,
            entries: rd.entries.clone(),
            hs: rd.hard_state.take(),
            commit: rd.commit,
            last: None,
            after: rd.persisted_messages.drain(..).collect(),
        };
        let last = w.entries.last().map(|e| (e.term, e.index));
        node.writes.push_back(Write { last, ..w });
        // Drivers recycle readies; the sweep does too, so the reused buffers run under faults.
        if let Some(r) = node.raft.as_mut() {
            r.recycle(rd);
        }
    }

    /// Completes the oldest pending write of `id`.
    pub fn durable(&mut self, id: NodeId) -> bool {
        let node = self.nodes.get_mut(&id).unwrap();
        let Some(w) = node.writes.pop_front() else {
            return false;
        };
        node.disk.apply(&w);
        if let (Some(r), Some((t, i))) = (node.raft.as_mut(), w.last) {
            r.persisted(t, i);
        }
        self.net.extend(w.after);
        true
    }

    pub fn crash(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(&id).unwrap();
        node.raft = None;
        node.writes.clear();
        node.applied.clear();
        self.net.retain(|m| m.to != id && m.from != id);
    }

    pub fn restart(&mut self, id: NodeId) {
        let rng = self.rng.fork();
        let cfg = (self.cfg)(id);
        let node = self.nodes.get_mut(&id).unwrap();
        let raft = Raft::restore(
            cfg,
            node.disk.hs.clone(),
            node.disk.base.0,
            node.disk.base.1,
            node.disk.entries.clone(),
            rng,
        )
        .unwrap();
        node.raft = Some(raft);
    }

    pub fn deliver(&mut self, i: usize) {
        let m = self.net.swap_remove(i);
        if self.cut.contains(&(m.from, m.to)) {
            return;
        }
        if let Some(r) = self.recoverers.get_mut(&m.to) {
            r.step(m);
            self.drain_recoverers();
            return;
        }
        if let Some(n) = self.nodes.get_mut(&m.to)
            && let Some(r) = n.raft.as_mut()
        {
            r.step(m);
        }
    }

    pub fn propose(&mut self) -> bool {
        let Some(l) = self.leader() else { return false };
        self.proposals += 1;
        let data = Bytes::from(self.proposals.to_be_bytes().to_vec());
        self.raft_mut(l).propose(data).is_ok()
    }

    /// Node `id` drops what it knows to be committed and has persisted.
    pub fn purge(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(&id).unwrap();
        let Some(raft) = node.raft.as_mut() else {
            return;
        };
        raft.purge(raft.commit());
        let base = raft.first_index() - 1;
        node.writes.push_back(Write {
            purge: Some((base, raft.term_at(base).unwrap())),
            ..Write::default()
        });
    }

    /// One random event.
    pub fn step(&mut self) {
        if self.faults.purge > 0.0 && self.rng.chance(self.faults.purge) {
            let id = self.rng.below(self.nodes.len() as u64) + 1;
            self.purge(id);
        }
        let roll = self.rng.unit();
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        let pick = ids[self.rng.below(ids.len() as u64) as usize];
        if roll < self.faults.crash {
            if self.nodes[&pick].raft.is_some() {
                self.crash(pick);
            } else {
                self.restart(pick);
            }
        } else if roll < self.faults.crash + self.faults.partition {
            if self.cut.is_empty() {
                self.partition(&ids, pick);
            } else {
                self.cut.clear();
            }
        } else if roll < 0.35 && !self.net.is_empty() {
            let i = self.rng.below(self.net.len() as u64) as usize;
            if self.rng.chance(self.faults.loss) {
                self.net.swap_remove(i);
            } else {
                if self.rng.chance(self.faults.duplicate) {
                    let m = self.net[i].clone();
                    self.net.push(m);
                }
                self.deliver(i);
            }
        } else if roll < 0.55 {
            self.durable(pick);
        } else if roll < 0.62 {
            self.propose();
        } else if roll < 0.64 {
            self.read(pick);
        } else if self.nodes[&pick].raft.is_some() {
            self.raft_mut(pick).tick();
        } else {
            // A crashed node comes back now and then.
            if self.rng.chance(0.05) {
                self.restart(pick);
            }
        }
        self.flush_ready();
        self.events += 1;
        if self.events.is_multiple_of(16) {
            self.check();
        }
    }

    /// Runs `events` random events, then heals and settles so that progress can be checked.
    pub fn run(&mut self, events: usize) {
        for _ in 0..events {
            self.step();
        }
    }

    /// Heals, restarts every node and runs without faults until the leader has committed
    /// everything it holds, then checks every node applied the same prefix.
    pub fn settle(&mut self) {
        self.check();
        self.cut.clear();
        self.faults = Faults::none();
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in &ids {
            if self.nodes[id].raft.is_none() {
                self.restart(*id);
            }
        }
        for _ in 0..2_000 {
            self.tick_all(1);
            if let Some(l) = self.leader() {
                let r = self.raft(l);
                if r.commit() == r.last_index()
                    && ids.iter().all(|i| self.raft(*i).commit() == r.commit())
                {
                    break;
                }
            }
        }
        self.check();
        let l = self.leader().expect("a leader after settling");
        let commit = self.raft(l).commit();
        for &i in self.acked.keys() {
            assert!(i <= commit, "acked {i} beyond the final commit {commit}");
        }
        for id in &ids {
            assert_eq!(self.raft(*id).commit(), commit, "node {id} caught up");
        }
    }
}
