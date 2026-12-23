//! A transaction's commit through the real log on a one-voter group, the work the leader
//! does per commit: the engine's commit, the record's encoding, its share of a group-commit
//! window (seal with the production cipher, Raft, the log store's append and flush to a disk
//! that keeps nothing) and the acknowledgement on apply. Windows of 100 single-row
//! transactions of a 100-byte value. Reports time (criterion); allocations per transaction are
//! asserted against a budget. With `PSCALE_TXN_LOOP=<windows>` it runs that many windows and
//! exits, for an instruction count under callgrind (`scripts/txlog-vs-pg.sh`).

mod leader;

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use leader::Leader;
use pscale_sim::SimTime;
use pscale_txlog::GroupId;
use pscale_txn::{BeginOptions, Commit, CommitLog, CommitRecord, Engine, Isolation, Step};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

/// The database whose rows are written.
const DB: u64 = 11;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const TXNS: usize = 100;
const GROUP: GroupId = 1;
/// Allocations the log adds per window, over the engine committing the same transactions
/// to a log that discards them and making each window durable at once. None is per
/// transaction: the entry's sealed bytes (1) and the shared header of the entry's `Bytes`
/// when Raft first hands it out (1). The log key is derived once per 1,024 entries.
const LOG_BUDGET: usize = 2;

/// The leader of the group that all is written in.
struct One {
    l: Leader,
    now: u64,
    next_key: u64,
}

impl One {
    fn new() -> Self {
        Self {
            l: Leader::of(GROUP),
            now: 0,
            next_key: 0,
        }
    }

    /// One window: `TXNS` single-row transactions, committed and acknowledged.
    fn window(&mut self, value: &[u8]) {
        self.now += 1_000_000;
        self.l.replica.advance(SimTime::from_nanos(self.now));
        for _ in 0..TXNS {
            let mut key = [0u8; 16];
            key[..8].copy_from_slice(&DB.to_be_bytes());
            key[8..].copy_from_slice(&(self.next_key % 10_000).to_be_bytes());
            self.next_key += 1;
            let e = self.l.replica.engine().expect("serving");
            let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
            assert_eq!(e.write(id, &key, Some(value), false), Ok(Step::Done(())));
            let c = self
                .l
                .replica
                .commit(id, &mut self.l.node, &mut self.l.sink);
            assert!(matches!(c, Ok(Commit::Pending(_))));
        }
        let mut h = self.l.replica.host(&mut self.l.sink);
        self.l.node.close_windows(&mut h);
        self.l.drain();
        assert_eq!(
            black_box(self.l.replica.take_acked()).len(),
            TXNS,
            "all acknowledged"
        );
        let commit = self.l.node.raft(GROUP).unwrap().commit();
        let mut h = self.l.replica.host(&mut self.l.sink);
        self.l.node.purge(&mut h, GROUP, commit);
        self.l.drain();
    }
}

struct Discard;

impl CommitLog for Discard {
    fn append(&mut self, record: &CommitRecord) {
        black_box(record);
    }
}

/// The same transactions on an engine alone, durable at once.
fn engine_alone(value: &[u8], windows: usize) -> u64 {
    let mut e = Engine::new(
        pscale_txn::Settings::default(),
        pscale_clock::Timestamp::ZERO,
    );
    let mut next = 0u64;
    let mut now = 0;
    let mut ids = Vec::with_capacity(TXNS);
    let mut run = |e: &mut Engine| {
        now += 1_000_000;
        e.advance(SimTime::from_nanos(now));
        for _ in 0..TXNS {
            let mut key = [0u8; 16];
            key[..8].copy_from_slice(&DB.to_be_bytes());
            key[8..].copy_from_slice(&(next % 10_000).to_be_bytes());
            next += 1;
            let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
            assert_eq!(e.write(id, &key, Some(value), false), Ok(Step::Done(())));
            assert!(matches!(e.commit(id, &mut Discard), Ok(Commit::Pending(_))));
            ids.push(id);
        }
        // Durable a window at a time, as the log makes them: the engine holds a window of
        // committing transactions, as it does behind the log.
        for id in ids.drain(..) {
            e.on_durable(id);
        }
    };
    for _ in 0..200 {
        run(&mut e);
    }
    let region = Region::new(GLOBAL);
    for _ in 0..windows {
        run(&mut e);
    }
    region.change().allocations as u64
}

fn bench(c: &mut Criterion) {
    let value = [7u8; 100];
    let mut l = One::new();
    if let Some(n) = std::env::var("PSCALE_TXN_LOOP")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        for _ in 0..n {
            l.window(&value);
        }
        return;
    }
    for _ in 0..200 {
        l.window(&value);
    }
    let region = Region::new(GLOBAL);
    for _ in 0..100 {
        l.window(&value);
    }
    let n = region.change().allocations as u64;
    let alone = engine_alone(&value, 100);
    assert!(
        n <= alone + (LOG_BUDGET * 100) as u64,
        "{n} allocations per {} transactions through the log, {alone} on the engine alone",
        TXNS * 100
    );
    let mut g = c.benchmark_group("txn_log");
    g.throughput(Throughput::Elements(TXNS as u64));
    g.bench_function("commit_window", |b| b.iter(|| l.window(&value)));
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
