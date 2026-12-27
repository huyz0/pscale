//! AC-18: the MVCC engine on the real log. Six txlog voters two per AZ on the Tokyo profile;
//! on whichever node leads, clients interleave SERIALIZABLE transactions on the leader's
//! engine through its group's log, under the fault matrix's failovers, crash-restarts and an
//! AZ+1 loss with recovery. A commit is acknowledged only once its entry committed and
//! applied; every voter replays the log into its own memtable. At the end these are equal and
//! hold every acknowledged write, and the history checker finds no anomaly at SERIALIZABLE. Beside
//! them others fill tables by whole sheets, in records large enough for an entry of their own (OQ-109):
//! each table is on every voter as a whole, or on none.

#[path = "../../txlog/tests/common/mod.rs"]
#[allow(unused_imports)]
mod txlog;

#[path = "common/dsg.rs"]
#[allow(dead_code)]
mod dsg;
#[path = "common/filled.rs"]
mod filled;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use dsg::{Graph, Observed};
use filled::{Tables, numbers, versions};
use pscale_bucket::Parts;
use pscale_clock::Timestamp;
use pscale_raft::{Index, Term};
use pscale_sim::{Entropy, NodeId, SimDisk, SimTime, World};
use pscale_txlog::{Applied, Dropped, Node};
use pscale_txn::{BeginOptions, Commit, Isolation, Replica, Settings, Step, TxnId};
use txlog::cluster::{App, GROUP, Out, TxNode};
use txlog::keys::TestCiphers;
use txlog::matrix::{Plan, run_with, settings};

/// The database these transactions run in: one of the harness's keyed databases.
const DB: u64 = 100;
const KEYS: u8 = 4;
/// Transactions open at once on a leader.
const SESSIONS: usize = 5;
/// Retries of a blocked operation before the session gives up.
const PATIENCE: u32 = 6;
/// Clients start nothing after this, so the run ends quiet (the fault matrix runs ten
/// seconds of faults, then thirty of quiet).
const STOP_AT: SimTime = SimTime::from_nanos(15_000_000_000);
/// A record of so many bytes is sealed as it is written, and its plaintext not kept.
const WINDOW: usize = 1 << 10;
/// A client's turn: one operation of one session.
const CLIENT_EVERY: std::time::Duration = std::time::Duration::from_millis(2);

fn key(k: u8) -> [u8; 9] {
    let mut b = [0u8; 9];
    b[..8].copy_from_slice(&DB.to_be_bytes());
    b[8] = k;
    b
}

#[derive(Debug)]
enum Op {
    Read(u8),
    Write(u8),
}

struct Session {
    id: TxnId,
    ops: Vec<Op>,
    pc: usize,
    tag: u64,
    seen: Observed,
    blocked: u32,
}

/// Every transaction's fate, across nodes.
#[derive(Default)]
struct History {
    /// Committing, by (node, transaction): what it read and wrote, and its timestamp.
    pending: BTreeMap<(u64, TxnId), (Observed, Timestamp)>,
    acked: Vec<(Observed, Timestamp)>,
    unknown: Vec<(Observed, Timestamp)>,
    /// Commits the replica reported failed for certain: none of their writes may commit.
    failed: Vec<(Observed, Timestamp)>,
    aborted: u64,
    tables: Tables,
}

struct TxnApp {
    node: u64,
    replica: Replica,
    rng: Entropy,
    sessions: Vec<Session>,
    next_tag: u64,
    history: Rc<RefCell<History>>,
    acked_ids: Vec<u64>,
}

impl TxnApp {
    fn new(node: u64, seed: u64, history: Rc<RefCell<History>>) -> Self {
        Self {
            node,
            replica: Replica::new(Settings::default(), GROUP),
            rng: Entropy::new(seed ^ (node * 104_729)),
            sessions: Vec::new(),
            next_tag: 0,
            history,
            acked_ids: Vec::new(),
        }
    }

    fn start(&mut self) {
        let Some(e) = self.replica.engine() else {
            return;
        };
        let id = e.begin(BeginOptions::new(Isolation::Serializable));
        self.next_tag += 1;
        let tag = (self.node << 40) | self.next_tag;
        let n = 1 + self.rng.below(3) as usize;
        let mut ops: Vec<Op> = (0..n)
            .map(|_| Op::Read(self.rng.below(u64::from(KEYS)) as u8))
            .collect();
        // Half the time a read-modify-write of a key it read, the rest a blind-ish write.
        let w = match ops[0] {
            Op::Read(k) if self.rng.chance(0.5) => k,
            _ => self.rng.below(u64::from(KEYS)) as u8,
        };
        ops.push(Op::Write(w));
        self.sessions.push(Session {
            id,
            ops,
            pc: 0,
            tag,
            seen: Observed {
                own: Some(tag),
                ..Observed::default()
            },
            blocked: 0,
        });
    }

    /// One step of session `i`; returns false once the session ended.
    fn step(&mut self, i: usize, node: &mut Node<SimDisk, TestCiphers>, out: &mut Out) -> bool {
        let s = &mut self.sessions[i];
        let e = self.replica.engine().expect("serving");
        if s.pc == s.ops.len() {
            return match self.replica.commit(s.id, node, out) {
                Ok(Commit::Pending(ts)) => {
                    let seen = std::mem::take(&mut s.seen);
                    self.history
                        .borrow_mut()
                        .pending
                        .insert((self.node, s.id), (seen, ts));
                    false
                }
                Ok(Commit::Done(_)) => unreachable!("every transaction writes"),
                Ok(Commit::RolledBack) | Err(_) => {
                    self.history.borrow_mut().aborted += 1;
                    false
                }
            };
        }
        let r = match s.ops[s.pc] {
            Op::Read(k) => e.read(s.id, &key(k)).map(|st| match st {
                Step::Done(v) => {
                    let v = v.has().expect("no files");
                    let v = v.map(|v| u64::from_be_bytes(v.try_into().expect("8 bytes")));
                    s.seen.reads.push((k, v));
                    Step::Done(())
                }
                Step::Wait(w) => Step::Wait(w),
            }),
            Op::Write(k) => {
                let v = (s.tag << 8) | s.pc as u64;
                let r = e.write(s.id, &key(k), Some(&v.to_be_bytes()), false);
                if let Ok(Step::Done(())) = r {
                    s.seen.writes.push((k, v));
                }
                r
            }
        };
        match r {
            Ok(Step::Done(())) => {
                s.pc += 1;
                true
            }
            Ok(Step::Wait(_)) if s.blocked < PATIENCE => {
                s.blocked += 1;
                true
            }
            Ok(Step::Wait(_)) | Err(_) => {
                let _ = e.rollback(s.id);
                self.history.borrow_mut().aborted += 1;
                false
            }
        }
    }

    fn settle_outcomes(&mut self) {
        let mut h = self.history.borrow_mut();
        for id in self.replica.take_acked() {
            if let Some(ts) = h.tables.acknowledged((self.node, id)) {
                self.acked_ids.push(ts.as_u64());
                continue;
            }
            let (seen, ts) = h.pending.remove(&(self.node, id)).expect("acked once");
            self.acked_ids.push(ts.as_u64());
            h.acked.push((seen, ts));
        }
        for id in self.replica.take_unknown() {
            if let Some(p) = h.pending.remove(&(self.node, id)) {
                h.unknown.push(p);
            }
        }
        for (id, _) in self.replica.take_failed() {
            if let Some(p) = h.pending.remove(&(self.node, id)) {
                h.failed.push(p);
            }
            h.tables.failed((self.node, id));
        }
    }
}

impl App for TxnApp {
    fn client(&mut self, node: &mut Node<SimDisk, TestCiphers>, out: &mut Out, now: SimTime) {
        self.replica.advance(now);
        if now >= STOP_AT && self.sessions.is_empty() {
            return;
        }
        if self.replica.engine().is_none() {
            self.sessions.clear();
            return;
        }
        if self.sessions.len() < SESSIONS && now < STOP_AT {
            self.start();
        }
        if now < STOP_AT && self.rng.chance(0.02) {
            self.next_tag += 1;
            let tag = (self.node << 40) | self.next_tag;
            let (e, n) = (self.replica.engine().expect("serving"), self.rng.below(100));
            let id = filled::fill(e, DB, tag, 64 + n as u16);
            if let Ok(Commit::Pending(ts)) = self.replica.commit(id, node, out) {
                let mut h = self.history.borrow_mut();
                h.tables
                    .pending
                    .insert((self.node, id), (tag, 64 + n as u16, ts));
            }
        }
        let i = self.rng.below(self.sessions.len() as u64) as usize;
        if !self.step(i, node, out) {
            self.sessions.swap_remove(i);
        }
    }

    fn proposed(&mut self, window: u64, term: Term, index: Index) {
        self.replica.proposed(window, term, index);
    }

    fn dropped(&mut self, window: u64, why: Dropped) {
        self.replica.dropped(window, why);
    }

    fn apply(&mut self, a: &Applied<'_>) {
        self.replica.apply(a).expect("a committed record replays");
    }

    fn observe(&mut self, node: &Node<SimDisk, TestCiphers>) {
        self.replica.observe(node);
        self.settle_outcomes();
    }

    fn take_acked(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.acked_ids)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn reboot(&mut self) {
        self.replica = Replica::new(Settings::default(), GROUP);
        self.sessions.clear();
        let mut h = self.history.borrow_mut();
        let mine: Vec<_> = h
            .pending
            .keys()
            .filter(|k| k.0 == self.node)
            .copied()
            .collect();
        for k in mine {
            let p = h.pending.remove(&k).expect("listed");
            h.unknown.push(p);
        }
    }
}

fn memtable(w: &World<TxNode>, n: NodeId) -> Option<&Parts> {
    w.node(n).app.as_ref().map(|a| {
        a.as_any()
            .downcast_ref::<TxnApp>()
            .expect("a txn app")
            .replica
            .memory()
    })
}

/// Runs `plan` with a transaction app on every node and checks AC-18's oracle.
fn check(seed: u64, plan: Plan) -> (usize, usize) {
    let history = Rc::new(RefCell::new(History::default()));
    let h = history.clone();
    let settings = pscale_txlog::Settings {
        window_bytes: WINDOW,
        ..settings()
    };
    let (w, shared) = run_with(seed, plan, settings, move |w| {
        for n in 0..6 {
            let id = w.node(n).id;
            w.node_mut(n).app = Some(Box::new(TxnApp::new(id, seed, h.clone())));
            w.node_mut(n).every = CLIENT_EVERY;
        }
    });
    let voters = shared.config.borrow().record.voters.clone();
    let live: Vec<NodeId> = (0..6)
        .filter(|&n| !w.is_down(n) && voters.contains(&w.node(n).id))
        .collect();
    assert!(!live.is_empty());
    let reference = versions(memtable(&w, live[0]).expect("an app"));
    for &n in &live[1..] {
        assert_eq!(
            versions(memtable(&w, n).expect("an app")),
            reference,
            "seed {seed}: voter {} applied another memtable than voter {}",
            w.node(n).id,
            w.node(live[0]).id
        );
    }
    let mut h = history.borrow_mut();
    let leftover: Vec<_> = std::mem::take(&mut h.pending).into_values().collect();
    h.unknown.extend(leftover);
    let has = |k: u8, ts: Timestamp, v: u64| {
        reference
            .get(&key(k)[..])
            .is_some_and(|c| c.contains(&(ts, Some(v.to_be_bytes().to_vec()))))
    };
    for (seen, ts) in &h.acked {
        for &(k, v) in &seen.writes {
            assert!(
                has(k, *ts, v),
                "seed {seed}: acknowledged write {v:#x} at {ts} lost"
            );
        }
    }
    for (seen, ts) in &h.failed {
        for &(k, v) in &seen.writes {
            assert!(
                !has(k, *ts, v),
                "seed {seed}: write {v:#x} at {ts} committed after its commit failed"
            );
        }
    }
    filled::check(seed, &h.tables, &reference);
    let mut committed: Vec<Observed> = h.acked.iter().map(|(o, _)| o.clone()).collect();
    for (seen, ts) in &h.unknown {
        if seen.writes.iter().all(|&(k, v)| has(k, *ts, v)) {
            committed.push(seen.clone());
        }
    }
    let order: BTreeMap<u8, Vec<u64>> = reference
        .iter()
        .filter(|(k, _)| k.len() == 9)
        .map(|(k, chain)| (k[8], numbers(chain)))
        .collect();
    let g = Graph::build(&committed, &order);
    assert_eq!(g.g1(), None, "seed {seed} {plan:?}: G1");
    assert_eq!(g.g_single(), None, "seed {seed} {plan:?}: G-single");
    assert_eq!(
        g.any_cycle(),
        None,
        "seed {seed} {plan:?}: a SERIALIZABLE cycle"
    );
    if !plan.crashes && !plan.lose_az {
        let n = h.tables.done.len();
        assert!(n > 5, "seed {seed}: {n} tables");
    }
    (h.acked.len(), committed.len())
}

/// Seeds per plan, two to a test: the gate stops a test after five minutes (instrumented).
const SEEDS: u64 = 10;
const PER_TEST: u64 = 2;
const _: () = assert!(
    5 * PER_TEST == SEEDS,
    "five tests per plan cover every seed"
);

fn healthy(part: u64) {
    for seed in part * PER_TEST..(part + 1) * PER_TEST {
        let (acked, _) = check(seed, Plan::default());
        assert!(acked > 50, "seed {seed}: only {acked} acknowledged");
    }
}

fn failovers(part: u64) {
    let plan = Plan {
        loss: 0.01,
        duplicate: 0.01,
        partitions: true,
        crashes: true,
        old_leader: true,
        ..Plan::default()
    };
    for seed in 100 + part * PER_TEST..100 + (part + 1) * PER_TEST {
        check(seed, plan);
    }
}

fn az_plus_one(part: u64) {
    let plan = Plan {
        lose_az: true,
        lose_one_more: true,
        ..Plan::default()
    };
    for seed in 300 + part * PER_TEST..300 + (part + 1) * PER_TEST {
        check(seed, plan);
    }
}

#[test]
fn a_healthy_group_commits_through_the_log_and_every_voter_agrees() {
    healthy(0);
}

#[test]
fn a_healthy_group_commits_through_the_log_seeds_2_3() {
    healthy(1);
}

#[test]
fn a_healthy_group_commits_through_the_log_seeds_4_5() {
    healthy(2);
}

#[test]
fn a_healthy_group_commits_through_the_log_seeds_6_7() {
    healthy(3);
}

#[test]
fn a_healthy_group_commits_through_the_log_seeds_8_9() {
    healthy(4);
}

#[test]
fn failovers_crash_restarts_and_lossy_links() {
    failovers(0);
}

#[test]
fn failovers_crash_restarts_and_lossy_links_seeds_102_103() {
    failovers(1);
}

#[test]
fn failovers_crash_restarts_and_lossy_links_seeds_104_105() {
    failovers(2);
}

#[test]
fn failovers_crash_restarts_and_lossy_links_seeds_106_107() {
    failovers(3);
}

#[test]
fn failovers_crash_restarts_and_lossy_links_seeds_108_109() {
    failovers(4);
}

#[test]
fn az_plus_one_lost_and_recovered() {
    az_plus_one(0);
}

#[test]
fn az_plus_one_lost_and_recovered_seeds_302_303() {
    az_plus_one(1);
}

#[test]
fn az_plus_one_lost_and_recovered_seeds_304_305() {
    az_plus_one(2);
}

#[test]
fn az_plus_one_lost_and_recovered_seeds_306_307() {
    az_plus_one(3);
}

#[test]
fn az_plus_one_lost_and_recovered_seeds_308_309() {
    az_plus_one(4);
}
