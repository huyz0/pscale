//! Groups of three hand-driven nodes, and what their leaders tell each other.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_sim::Entropy;
use pscale_txn::{Branch, Message, Probe, Say, TxnId, TxnName};

use crate::three::*;

pub const RC: Isolation = Isolation::ReadCommitted;
pub const RR: Isolation = Isolation::RepeatableRead;
pub const ALL: [usize; 3] = [0, 1, 2];

/// How a transaction ended for its client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Committed,
    Aborted(TxnError),
    Unknown,
}

pub struct Groups {
    pub g: Vec<Three>,
    /// Messages on their way, each at the step it arrives.
    pub wire: Vec<(u64, Message)>,
    /// Every message sent, in order.
    pub sent: Vec<Message>,
    /// What each node told: a transaction's id is the node's own.
    pub ends: BTreeMap<(GroupId, usize, TxnId), End>,
    /// The nodes that were asked to commit.
    by: BTreeMap<Branch, usize>,
    pub steps: u64,
    /// Probes for deadlocks on their way, how they fare, and who failed by one.
    pub probes: Vec<(u64, Probe)>,
    pub fate: fn(&mut Entropy) -> Vec<u64>,
    pub random: Entropy,
    pub victims: Vec<(usize, TxnId)>,
    /// How many probes were sent.
    pub asked: usize,
    /// The names somebody's session still keeps.
    pub kept: Vec<TxnName>,
}

pub fn name(number: u64) -> TxnName {
    TxnName {
        node: 1,
        start: 1,
        number,
    }
}

impl Groups {
    /// `n` groups, each serving, on clocks wrong by up to 4 ms.
    pub fn new(n: u64) -> Self {
        Self::with_window(n, Settings::default().window_bytes)
    }

    /// The same with windows of `window` bytes.
    pub fn with_window(n: u64, window: usize) -> Self {
        let mut s = Self {
            g: (0..n)
                .map(|i| Three::of(G + i, window, &Membership::new([1, 2, 3])))
                .collect(),
            wire: vec![],
            sent: vec![],
            ends: BTreeMap::new(),
            by: BTreeMap::new(),
            steps: 0,
            probes: vec![],
            fate: |_| vec![0],
            random: Entropy::new(1),
            victims: vec![],
            asked: 0,
            kept: vec![],
        };
        for (i, t) in s.g.iter_mut().enumerate() {
            t.error = Some(Duration::from_millis(4));
            // The one that decides is behind the rest.
            t.ahead = Duration::from_millis(4 * i.min(1) as u64);
        }
        s.until(|s| (0..s.g.len()).all(|g| s.leader(g).is_some()));
        s
    }

    /// The node of group `g` that serves.
    pub fn leader(&mut self, g: usize) -> Option<usize> {
        ALL.into_iter()
            .find(|&i| self.g[g].reps[i].engine().is_some())
    }

    /// The replica that serves group `g`.
    pub fn rep(&mut self, g: usize) -> &mut Replica {
        let l = self.leader(g).expect("serves");
        &mut self.g[g].reps[l]
    }

    /// Ten milliseconds everywhere. `fate` says after how many steps a message arrives, or
    /// arrives again.
    pub fn step_with(&mut self, mut fate: impl FnMut(&mut Self, Message) -> Vec<u64>) {
        self.steps += 1;
        let due = self.wire.extract_if(.., |(at, _)| *at <= self.steps);
        for (_, m) in due.collect::<Vec<_>>() {
            // A test may ask in the name of a group that is not there.
            let Some(t) = self.g.get_mut((m.to.group - G) as usize) else {
                continue;
            };
            for i in ALL {
                let (n, h) = (&mut t.nodes[i], &mut t.hosts[i]);
                t.reps[i].receive_message(m, n, h);
            }
        }
        self.carry_probes();
        let mut out = vec![];
        for t in &mut self.g {
            for i in ALL {
                t.reps[i].keep(self.kept.iter().copied());
                let (n, h) = (&mut t.nodes[i], &mut t.hosts[i]);
                n.close_windows(&mut t.reps[i].host(h));
            }
            t.tick(&ALL);
            for i in ALL {
                let (n, h, r) = (&mut t.nodes[i], &mut t.hosts[i], &mut t.reps[i]);
                r.pursue(n, h);
                out.append(&mut r.take_messages());
                let acked: Vec<_> = r.take_acked().collect();
                let acked = acked.into_iter().map(|id| (id, End::Committed));
                let failed = r.take_failed().into_iter();
                let failed = failed.map(|(id, e)| (id, End::Aborted(e)));
                let unknown = r.take_unknown().into_iter().map(|id| (id, End::Unknown));
                for (id, end) in acked.chain(failed).chain(unknown) {
                    let old = self.ends.insert((t.group, i, id), end);
                    assert_eq!(old, None, "told twice of {id:?}");
                    // Only a node that was asked says yes: ids are each node's own.
                    let mut asked = self.by.iter();
                    let ours = asked.any(|(b, by)| (b.group, *by, b.id) == (t.group, i, id));
                    assert!(ours || end != End::Committed, "{id:?} told by node {i}");
                }
            }
        }
        self.note_victims();
        for m in out {
            self.sent.push(m);
            for late in fate(self, m) {
                self.wire.push((self.steps + 1 + late, m));
            }
        }
    }

    /// Every group gets the probes for a transaction: here nobody knows where it has parts.
    fn carry_probes(&mut self) {
        for t in &mut self.g {
            for r in &mut t.reps {
                for p in r.take_probes() {
                    self.asked += 1;
                    let late = (self.fate)(&mut self.random);
                    let at = late.iter().map(|l| (self.steps + l, p.clone()));
                    self.probes.extend(at);
                }
            }
        }
        let due = self.probes.extract_if(.., |(at, _)| *at <= self.steps);
        for (_, p) in due.collect::<Vec<_>>() {
            let reps = self.g.iter_mut().flat_map(|t| &mut t.reps);
            reps.for_each(|r| r.receive_probe(p.clone()));
        }
        self.note_victims();
    }

    fn note_victims(&mut self) {
        for (g, t) in self.g.iter_mut().enumerate() {
            let lost = t.reps.iter_mut().flat_map(|r| r.take_deadlocked());
            self.victims.extend(lost.map(|id| (g, id)));
        }
    }

    /// Gives group `g` what is on its way to it, and lets its leader go on.
    pub fn deliver(&mut self, g: usize) {
        let to = G + g as u64;
        let now: Vec<_> = (self.wire.extract_if(.., |(_, m)| m.to.group == to)).collect();
        let t = &mut self.g[g];
        for i in ALL {
            let (n, h) = (&mut t.nodes[i], &mut t.hosts[i]);
            for (_, m) in &now {
                t.reps[i].receive_message(*m, n, h);
            }
            t.reps[i].pursue(n, h);
        }
    }

    pub fn step(&mut self) {
        self.step_with(|_, _| vec![0]);
    }

    pub fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..4_000 {
            if done(self) {
                return;
            }
            self.step();
        }
        panic!("it never came to it");
    }

    pub fn steps(&mut self, n: u64) {
        (0..n).for_each(|_| self.step());
    }

    /// Cuts node `i` of group `g` off from the others of its group: other groups still reach it.
    pub fn cut(&mut self, g: usize, i: usize) {
        let i = i as NodeId + 1;
        for j in (1..=3).filter(|j| *j != i) {
            self.g[g].cut.extend([(i, j), (j, i)]);
        }
    }

    pub fn heal(&mut self) {
        self.g.iter_mut().for_each(|t| t.cut.clear());
    }

    /// Begins a part of `name` in group `g` that writes `v` to key `k`.
    pub fn write(&mut self, g: usize, name: TxnName, k: u8, v: u8) -> Branch {
        let r = self.rep(g);
        let (id, b) = r.begin_part(name, BeginOptions::new(RC)).expect("serves");
        let e = r.engine().expect("serves");
        assert_eq!(e.write(id, &key(k), Some(&[v]), false), Ok(Step::Done(())));
        b
    }

    /// Commits `parts`, the first in group `g`.
    pub fn commit(&mut self, g: usize, parts: &[Branch]) -> Result<bool, TxnError> {
        let others: Vec<_> = parts[1..].iter().map(|b| (*b, 0)).collect();
        self.commit_after(g, parts[0], others)
    }

    /// Commits `part`, in group `g`, with `others`, each once so many writes have arrived there.
    pub fn commit_after(
        &mut self,
        g: usize,
        part: Branch,
        others: Vec<(Branch, u64)>,
    ) -> Result<bool, TxnError> {
        let l = self.leader(g).expect("serves");
        self.by.insert(part, l);
        let t = &mut self.g[g];
        let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
        t.reps[l].commit_with(part.id, DB, others, n, h)
    }

    /// Says at the leader of `b`'s group that `n` writes nobody waited for are done there.
    pub fn arrived(&mut self, b: Branch, n: u64, failed: Option<TxnError>) {
        let g = (b.group - G) as usize;
        let l = self.leader(g).expect("serves");
        let t = &mut self.g[g];
        t.reps[l].arrived(b, n, failed, &mut t.nodes[l], &mut t.hosts[l]);
    }

    pub fn end(&self, b: Branch) -> Option<End> {
        self.ends.get(&(b.group, *self.by.get(&b)?, b.id)).copied()
    }

    /// The newest version of key `k` in group `g`: every node there must have the same.
    pub fn newest(&self, g: usize, k: u8) -> Option<(Timestamp, u8)> {
        let all: Vec<_> = self.g[g].reps.iter().map(|r| newest_at(r, k)).collect();
        assert!(all.iter().all(|v| *v == all[0]), "group {g}: {all:?}");
        all[0]
    }

    /// The newest version of key `k` at the leader of group `g`: the others may hear of its
    /// commit a tick later.
    pub fn newest_led(&mut self, g: usize, k: u8) -> Option<(Timestamp, u8)> {
        let l = self.leader(g).expect("serves");
        newest_at(&self.g[g].reps[l], k)
    }

    /// Nothing is in doubt, held or kept anywhere, and every key can be written.
    pub fn check_clean(&mut self, keys: &[u8]) {
        for g in 0..self.g.len() {
            // A follower drops what is told with the leader's next outcome.
            let r = self.rep(g);
            assert_eq!(r.kept_outcomes().count(), 0, "group {g} keeps");
            assert_eq!(r.deciding(), 0, "group {g} decides");
            assert_eq!(r.engine().unwrap().in_doubt().count(), 0, "group {g}");
            for &k in keys {
                let e = self.rep(g).engine().unwrap();
                let id = e.begin(BeginOptions::new(RC));
                let w = e.write(id, &key(k), Some(&[0]), false);
                assert_eq!(w, Ok(Step::Done(())), "group {g} key {k}");
                e.rollback(id).unwrap();
            }
        }
    }

    /// What the leader of group `to` is of says to `say` about it.
    pub fn asked(&mut self, to: Branch, say: Say) -> Vec<Say> {
        let l = self.leader((to.group - G) as usize).expect("serves");
        self.asked_of(l, to, say)
    }

    /// The same of node `i`, whether it leads or not.
    pub fn asked_of(&mut self, i: usize, to: Branch, say: Say) -> Vec<Say> {
        let from = Branch {
            group: G + 9,
            term: 1,
            id: 99,
        };
        let t = &mut self.g[(to.group - G) as usize];
        let m = Message {
            to,
            from,
            db: DB,
            say,
        };
        t.reps[i].take_messages();
        let (n, h) = (&mut t.nodes[i], &mut t.hosts[i]);
        t.reps[i].receive_message(m, n, h);
        let said = t.reps[i].take_messages().into_iter();
        said.filter(|m| m.to == from).map(|m| m.say).collect()
    }
}

/// A transaction with a write of key 1 in each of `n` groups, and its commit under way.
pub fn begun(n: u64) -> (Groups, Vec<Branch>) {
    let mut s = Groups::new(n);
    s.kept = vec![name(1)];
    let parts: Vec<Branch> = (0..n as usize).map(|g| s.write(g, name(1), 1, 7)).collect();
    s.commit(0, &parts).unwrap();
    (s, parts)
}

fn newest_at(r: &Replica, k: u8) -> Option<(Timestamp, u8)> {
    let (mut ts, mut v) = (Timestamp::ZERO, None);
    while let Some(next) = r.memory().first_after(&key(k), ts) {
        ts = next;
        let value = r.memory().get(&key(k), ts).unwrap().value;
        v = value.map(|v| (ts, v[0]));
    }
    v
}
