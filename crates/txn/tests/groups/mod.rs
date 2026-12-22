//! Groups of three hand-driven nodes, and what their leaders tell each other.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_txn::{Branch, Message, Say, TxnId, TxnName};

use crate::three::*;

pub const RC: Isolation = Isolation::ReadCommitted;
pub const RR: Isolation = Isolation::RepeatableRead;
const ALL: [usize; 3] = [0, 1, 2];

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
    pub ends: BTreeMap<(GroupId, TxnId), End>,
    pub steps: u64,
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
        let window = Settings::default().window_bytes;
        let mut s = Self {
            g: (0..n)
                .map(|i| Three::of(G + i, window, &Membership::new([1, 2, 3])))
                .collect(),
            wire: vec![],
            sent: vec![],
            ends: BTreeMap::new(),
            steps: 0,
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
            let t = &mut self.g[(m.to.group - G) as usize];
            for i in ALL {
                let (n, h) = (&mut t.nodes[i], &mut t.hosts[i]);
                t.reps[i].receive_message(m, n, h);
            }
        }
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
                    let old = self.ends.insert((t.group, id), end);
                    assert_eq!(old, None, "told twice of {id:?}");
                }
            }
        }
        for m in out {
            self.sent.push(m);
            for late in fate(self, m) {
                self.wire.push((self.steps + 1 + late, m));
            }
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
    pub fn commit(&mut self, g: usize, parts: &[Branch]) -> Result<(), TxnError> {
        let l = self.leader(g).expect("serves");
        let t = &mut self.g[g];
        let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
        t.reps[l].commit_with(parts[0].id, DB, parts[1..].to_vec(), n, h)
    }

    pub fn end(&self, b: Branch) -> Option<End> {
        self.ends.get(&(b.group, b.id)).copied()
    }

    /// The newest version of key `k` in group `g`: every node there must have the same.
    pub fn newest(&self, g: usize, k: u8) -> Option<(Timestamp, u8)> {
        let all = self.g[g].reps.iter().map(|r| {
            let (mut ts, mut v) = (Timestamp::ZERO, None);
            while let Some(next) = r.memory().first_after(&key(k), ts) {
                ts = next;
                let value = r.memory().get(&key(k), ts).unwrap().value;
                v = value.map(|v| (ts, v[0]));
            }
            v
        });
        let all: Vec<_> = all.collect();
        assert!(all.iter().all(|v| *v == all[0]), "group {g}: {all:?}");
        all[0]
    }

    /// Nothing is in doubt, held or kept anywhere, and every key can be written.
    pub fn check_clean(&mut self, keys: &[u8]) {
        for g in 0..self.g.len() {
            // A follower drops what is told with the leader's next outcome.
            let r = self.rep(g);
            assert_eq!(r.kept_outcomes().count(), 0, "group {g} keeps");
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

    /// What the leader of group 1 says to `say` about `to`.
    pub fn asked(&mut self, to: Branch, say: Say) -> Vec<Say> {
        let from = Branch {
            group: G,
            term: 1,
            id: 99,
        };
        let l = self.leader(1).expect("serves");
        let t = &mut self.g[1];
        let m = Message {
            to,
            from,
            db: DB,
            say,
        };
        let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
        t.reps[l].receive_message(m, n, h);
        let said = t.reps[l].take_messages();
        said.iter()
            .for_each(|m| assert_eq!((m.to, m.from), (from, to)));
        said.into_iter().map(|m| m.say).collect()
    }
}
