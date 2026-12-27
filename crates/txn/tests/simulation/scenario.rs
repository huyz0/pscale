//! The scenario's nodes: a leader running the engine, clients sending
//! random transactions, and one failover.

use std::collections::BTreeMap;
use std::ops::{Bound, ControlFlow};
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_sim::{Actor, Clock, Config, Ctx, NodeId, Profile, World};
use pscale_txn::{
    BeginOptions, Commit, CommitLog, CommitRecord, Engine, Isolation, Settings, Step, TxnError,
    TxnId,
};

use crate::common::dsg::Observed;
use crate::common::{agrees, shared_read, shared_scan};

const KEYS: u64 = 6;
const TXNS_PER_CLIENT: u32 = 25;
pub const CLIENTS: usize = 6;
const FAILOVER: u64 = 1 << 62;
const DEADLOCK: u64 = 1 << 61;

#[derive(Clone, Debug)]
enum Op {
    Read(u8),
    /// Every key: a predicate read over the whole table.
    Scan,
    Write(u8, u64),
}

#[derive(Clone, Debug)]
enum Outcome {
    Committed(Vec<(u8, Option<u64>)>),
    Aborted(&'static str),
    Unknown,
}

#[derive(Clone, Debug)]
enum Msg {
    Run { no: u32, ops: Vec<Op> },
    Done { no: u32, outcome: Outcome },
}

struct Session {
    client: NodeId,
    no: u32,
    ops: Vec<Op>,
    pc: usize,
    reads: Vec<(u8, Option<u64>)>,
    committing: bool,
}

struct Pending(Vec<CommitRecord>);

impl CommitLog for Pending {
    fn append(&mut self, record: &CommitRecord) {
        self.0.push(record.clone());
    }
}

struct Leader {
    iso: Isolation,
    engine: Engine,
    epoch: u64,
    sessions: BTreeMap<TxnId, Session>,
    in_flight: BTreeMap<u64, (u64, TxnId, CommitRecord)>,
    next_token: u64,
    /// The log as the next leader will find it: records made durable.
    log: Vec<CommitRecord>,
    failover_at: Duration,
}

struct Client {
    leader: NodeId,
    no: u32,
    current: Option<Vec<Op>>,
    /// (ops, outcome) per transaction
    history: Vec<(Vec<Op>, Outcome)>,
}

enum Node {
    Leader(Box<Leader>),
    Client(Client),
}

fn value(node: NodeId, no: u32, i: usize) -> u64 {
    ((node as u64) << 32) | (u64::from(no) << 8) | i as u64
}

fn decode(v: &[u8]) -> u64 {
    u64::from_be_bytes(v.try_into().expect("8-byte values"))
}

impl Client {
    fn next(&mut self, ctx: &mut Ctx<'_, Msg>) {
        if self.no >= TXNS_PER_CLIENT {
            return;
        }
        self.no += 1;
        let n = 1 + ctx.rng().below(4) as usize;
        let ops: Vec<Op> = (0..n)
            .map(|i| {
                let key = ctx.rng().below(KEYS) as u8;
                let roll = ctx.rng().below(10);
                if roll == 0 {
                    Op::Scan
                } else if roll < 5 {
                    Op::Read(key)
                } else {
                    Op::Write(key, value(ctx.me(), self.no, i))
                }
            })
            .collect();
        self.current = Some(ops.clone());
        ctx.send(self.leader, Msg::Run { no: self.no, ops });
    }
}

impl Leader {
    fn finish(&mut self, ctx: &mut Ctx<'_, Msg>, id: TxnId, outcome: Outcome) {
        if let Some(s) = self.sessions.remove(&id) {
            ctx.send(s.client, Msg::Done { no: s.no, outcome });
        }
    }

    fn fail(&mut self, ctx: &mut Ctx<'_, Msg>, id: TxnId, err: TxnError) {
        let _ = self.engine.rollback(id);
        self.finish(ctx, id, Outcome::Aborted(err.sqlstate()));
        self.wake(ctx);
    }

    fn wake(&mut self, ctx: &mut Ctx<'_, Msg>) {
        for id in self.engine.take_woken() {
            if self.sessions.contains_key(&id) {
                ctx.set_timer(Duration::ZERO, (self.epoch << 40) | id);
            }
        }
    }

    fn step(&mut self, ctx: &mut Ctx<'_, Msg>, id: TxnId) {
        self.engine.advance(ctx.now());
        let Some(s) = self.sessions.get(&id) else {
            return;
        };
        if s.committing {
            return;
        }
        if s.pc == s.ops.len() {
            let mut log = Pending(Vec::new());
            match self.engine.commit(id, &mut log) {
                Ok(Commit::Done(_)) => {
                    let reads = self.sessions[&id].reads.clone();
                    self.finish(ctx, id, Outcome::Committed(reads));
                }
                Ok(Commit::Pending(_)) => {
                    let token = self.next_token;
                    self.next_token += 1;
                    self.in_flight
                        .insert(token, (self.epoch, id, log.0.pop().expect("one record")));
                    self.sessions.get_mut(&id).expect("open").committing = true;
                    ctx.fsync(token);
                }
                Ok(Commit::RolledBack) => self.finish(ctx, id, Outcome::Aborted("25P02")),
                Err(e) => self.fail(ctx, id, e),
            }
            self.wake(ctx);
            return;
        }
        let op = s.ops[s.pc].clone();
        if self.iso == Isolation::ReadCommitted {
            let _ = self.engine.statement(id);
        }
        let tracked = self.iso == Isolation::Serializable;
        let beside = match op {
            _ if tracked => None,
            Op::Read(k) => {
                shared_read(&mut self.engine, id, &[k]).map(|v| vec![(k, v.map(|v| decode(&v)))])
            }
            Op::Scan => shared_scan(&mut self.engine, id).map(|rows| {
                let mut seen: Vec<(u8, Option<u64>)> = (0..KEYS as u8).map(|k| (k, None)).collect();
                for (k, v) in rows {
                    seen[usize::from(k[0])].1 = Some(decode(&v));
                }
                seen
            }),
            Op::Write(..) => None,
        };
        let is_read = !matches!(op, Op::Write(..));
        let result = match op {
            Op::Read(k) => self.engine.read(id, &[k]).map(|st| match st {
                Step::Done(v) => Step::Done(vec![(k, v.has().expect("no files").map(decode))]),
                Step::Wait(w) => Step::Wait(w),
            }),
            Op::Scan => {
                let mut seen: Vec<(u8, Option<u64>)> = (0..KEYS as u8).map(|k| (k, None)).collect();
                self.engine
                    .scan(id, Bound::Unbounded, Bound::Unbounded, |k, v| {
                        seen[usize::from(k[0])].1 = Some(decode(v));
                        ControlFlow::Continue(())
                    })
                    .map(|st| match st {
                        Step::Done(m) => {
                            m.has().expect("no files");
                            Step::Done(seen)
                        }
                        Step::Wait(w) => Step::Wait(w),
                    })
            }
            Op::Write(k, v) => self
                .engine
                .write(id, &[k], Some(&v.to_be_bytes()), false)
                .map(|st| match st {
                    Step::Done(()) => Step::Done(Vec::new()),
                    Step::Wait(w) => Step::Wait(w),
                }),
        };
        if is_read && let Ok(step) = &result {
            agrees(beside, step, tracked);
        }
        match result {
            Err(e) => self.fail(ctx, id, e),
            Ok(Step::Wait(_)) => {
                let after = self.engine.deadlock_timeout(id).expect("open");
                ctx.set_timer(after, DEADLOCK | (self.epoch << 40) | id);
            }
            Ok(Step::Done(read)) => {
                let s = self.sessions.get_mut(&id).expect("open");
                s.reads.extend(read);
                s.pc += 1;
                let think = Duration::from_micros(ctx.rng().below(400));
                ctx.set_timer(think, (self.epoch << 40) | id);
            }
        }
    }

    fn failover(&mut self, ctx: &mut Ctx<'_, Msg>) {
        let floor = self
            .log
            .iter()
            .map(|r| r.commit_ts)
            .max()
            .unwrap_or(Timestamp::ZERO);
        let mut engine = Engine::new(settings(), floor);
        for r in &self.log {
            engine.replay(r).expect("the log is in order");
        }
        engine.advance(ctx.now());
        self.engine = engine;
        self.epoch += 1;
        let open: Vec<TxnId> = self.sessions.keys().copied().collect();
        for id in open {
            let outcome = if self.sessions[&id].committing {
                Outcome::Unknown
            } else {
                Outcome::Aborted("40001")
            };
            self.finish(ctx, id, outcome);
        }
    }
}

impl Actor for Node {
    type Msg = Msg;

    fn on_start(&mut self, ctx: &mut Ctx<'_, Msg>) {
        match self {
            Node::Leader(l) => ctx.set_timer(l.failover_at, FAILOVER),
            Node::Client(c) => c.next(ctx),
        }
    }

    fn on_message(&mut self, ctx: &mut Ctx<'_, Msg>, from: NodeId, msg: Msg) {
        match (self, msg) {
            (Node::Leader(l), Msg::Run { no, ops }) => {
                l.engine.advance(ctx.now());
                let id = l.engine.begin(BeginOptions::new(l.iso));
                l.sessions.insert(
                    id,
                    Session {
                        client: from,
                        no,
                        ops,
                        pc: 0,
                        reads: Vec::new(),
                        committing: false,
                    },
                );
                l.step(ctx, id);
            }
            (Node::Client(c), Msg::Done { no, outcome }) => {
                if no == c.no
                    && let Some(ops) = c.current.take()
                {
                    c.history.push((ops, outcome));
                    c.next(ctx);
                }
            }
            _ => unreachable!("leaders get Run, clients get Done"),
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx<'_, Msg>, timer: u64) {
        let Node::Leader(l) = self else { return };
        if timer == FAILOVER {
            l.failover(ctx);
            return;
        }
        let epoch = (timer & !DEADLOCK) >> 40;
        let id = timer & ((1 << 40) - 1);
        if epoch != l.epoch {
            return;
        }
        if timer & DEADLOCK != 0 {
            l.engine.advance(ctx.now());
            if let Err(e) = l.engine.check_deadlock(id) {
                l.fail(ctx, id, e);
            }
            return;
        }
        l.step(ctx, id);
    }

    fn on_durable(&mut self, ctx: &mut Ctx<'_, Msg>, token: u64) {
        let Node::Leader(l) = self else { return };
        let Some((epoch, id, record)) = l.in_flight.remove(&token) else {
            return;
        };
        if epoch != l.epoch {
            return; // the old leader's write, lost with it
        }
        l.engine.advance(ctx.now());
        l.log.push(record);
        l.engine.on_durable(id);
        let reads = l
            .sessions
            .get(&id)
            .map(|s| s.reads.clone())
            .unwrap_or_default();
        l.finish(ctx, id, Outcome::Committed(reads));
        l.wake(ctx);
    }
}

/// Every deleted row is one that later scans go around.
fn settings() -> Settings {
    Settings {
        dead_rows_noted: 1,
        ..Settings::default()
    }
}

fn profile() -> Profile {
    let path = format!(
        "{}/../../profiles/aws-ap-northeast-1.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    Profile::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

pub struct Run {
    pub committed: Vec<Observed>,
    pub order: BTreeMap<u8, Vec<u64>>,
    pub acked_writes: Vec<u64>,
    pub final_values: BTreeMap<u8, u64>,
    pub aborted_40001: usize,
    pub commits: usize,
}

pub fn run(seed: u64, iso: Isolation) -> Run {
    let leader = Leader {
        iso,
        engine: Engine::new(settings(), Timestamp::ZERO),
        epoch: 0,
        sessions: BTreeMap::new(),
        in_flight: BTreeMap::new(),
        next_token: 0,
        log: Vec::new(),
        failover_at: Duration::from_micros(5_000 + (seed * 7_919) % 40_000),
    };
    let mut nodes = vec![Node::Leader(Box::new(leader))];
    let mut az = vec![0];
    for i in 0..CLIENTS {
        nodes.push(Node::Client(Client {
            leader: 0,
            no: 0,
            current: None,
            history: Vec::new(),
        }));
        az.push(i % 3);
    }
    let mut world = World::new(profile(), az, nodes, Config::new(seed));
    world.run_until(pscale_sim::SimTime::ZERO + Duration::from_secs(30));
    let Node::Leader(l) = world.node(0) else {
        unreachable!()
    };
    assert_eq!(
        l.engine.keys_in_use(),
        0,
        "seed {seed}: a key is left behind"
    );
    let durable: Vec<u64> = l
        .log
        .iter()
        .flat_map(|r| r.writes.iter().map(|(_, v)| decode(v.as_deref().unwrap())))
        .collect();
    let mut order: BTreeMap<u8, Vec<u64>> = BTreeMap::new();
    for r in &l.log {
        for (k, v) in &r.writes {
            order
                .entry(k[0])
                .or_default()
                .push(decode(v.as_deref().unwrap()));
        }
    }
    let mut final_values = BTreeMap::new();
    for k in 0..KEYS as u8 {
        if let Some(v) = l
            .engine
            .memory()
            .get(&[k], Timestamp::MAX)
            .and_then(|v| v.value)
        {
            final_values.insert(k, decode(v));
        }
    }
    let (mut committed, mut acked_writes, mut aborted_40001, mut commits) =
        (Vec::new(), Vec::new(), 0, 0);
    for c in 1..=CLIENTS {
        let Node::Client(client) = world.node(c) else {
            unreachable!()
        };
        assert_eq!(
            client.history.len(),
            TXNS_PER_CLIENT as usize,
            "seed {seed}: client {c} finished"
        );
        for (idx, (ops, outcome)) in client.history.iter().enumerate() {
            let own = Some(value(c, idx as u32 + 1, 0));
            let mut writes: Vec<(u8, u64)> = Vec::new();
            for op in ops {
                if let Op::Write(k, v) = op {
                    writes.retain(|(wk, _)| wk != k);
                    writes.push((*k, *v));
                }
            }
            match outcome {
                Outcome::Committed(reads) => {
                    commits += 1;
                    acked_writes.extend(writes.iter().map(|(_, v)| *v));
                    committed.push(Observed {
                        reads: reads.clone(),
                        writes,
                        own,
                        born: Vec::new(),
                    });
                }
                Outcome::Unknown
                    if writes.iter().all(|(_, v)| durable.contains(v)) && !writes.is_empty() =>
                {
                    committed.push(Observed {
                        reads: Vec::new(),
                        writes,
                        own,
                        born: Vec::new(),
                    });
                }
                Outcome::Aborted("40001") => aborted_40001 += 1,
                _ => {}
            }
        }
    }
    // A transaction's overwritten values never reach the log: drop them from what it wrote.
    for t in &mut committed {
        t.writes.retain(|(_, v)| durable.contains(v));
    }
    Run {
        committed,
        order,
        acked_writes,
        final_values,
        aborted_40001,
        commits,
    }
}
