//! A transaction's commit through the real log on a one-voter group, the work the leader
//! does per commit: the engine's commit, the record's encoding, its share of a group-commit
//! window (seal with the production cipher, Raft, the log store's append and flush to a disk
//! that keeps nothing) and the acknowledgement on apply. Windows of 100 single-row
//! transactions of a 100-byte value. Reports time (criterion); allocations per transaction are
//! asserted against a budget. With `PSCALE_TXN_LOOP=<windows>` it runs that many windows and
//! exits, for an instruction count under callgrind (`scripts/txlog-vs-pg.sh`).

use std::alloc::System;
use std::collections::BTreeMap;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_crypto::Key;
use pscale_crypto::module::ModuleAead;
use pscale_raft::{Config, Index, Membership, NodeId, Role, Term};
use pscale_sim::{Entropy, LogDisk, SimTime};
use pscale_txlog::{
    Applied, Batch, Ciphers, ConfigRequest, Dropped, GroupId, Host, Node, SealError, Settings,
};
use pscale_txn::{BeginOptions, Commit, CommitLog, CommitRecord, Engine, Isolation, Replica, Step};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const TXNS: usize = 100;
const DBS: [u64; 1] = [11];
const GROUP: GroupId = 1;
/// Allocations the log adds per window, over the engine committing the same transactions
/// to a log that discards them and making each window durable at once. None is per
/// transaction: the entry's sealed bytes (1), the entry key's HKDF in aws-lc-rs (2), derived
/// per entry by design (security.md), and the shared header of the entry's `Bytes` when
/// Raft first hands it out (1). The cipher's own key schedule is a C malloc this counter
/// does not see (one per window, dhat).
const LOG_BUDGET: usize = 4;

/// The production key source: each database's DEK, ciphers whose nonces the module chooses.
struct Prod {
    deks: BTreeMap<u64, Key>,
}

impl Prod {
    fn new() -> Self {
        let deks = DBS
            .iter()
            .map(|&db| (db, Key::from_bytes([db as u8; 32])))
            .collect();
        Self { deks }
    }
}

impl Ciphers for Prod {
    type Aead = ModuleAead;
    fn dek(&self, db: u64) -> Option<Key> {
        self.deks.get(&db).cloned()
    }
    fn revoked(&self, _: u64) -> bool {
        false
    }
    fn aead(&mut self, key: &Key) -> ModuleAead {
        ModuleAead::new(key)
    }
}

/// A disk that takes writes and keeps nothing: the bench measures the node's work, not a
/// simulated disk's copies (a real one is a `pwrite` of the buffer under direct I/O).
#[derive(Default)]
struct NullDisk {
    files: Vec<u64>,
    bytes: u64,
}

impl LogDisk for NullDisk {
    fn list(&mut self) -> std::io::Result<Vec<u64>> {
        Ok(self.files.clone())
    }
    fn create(&mut self, file: u64) -> std::io::Result<()> {
        self.files.push(file);
        Ok(())
    }
    fn write_at(&mut self, _: u64, _: u64, data: &[u8]) -> std::io::Result<()> {
        self.bytes += black_box(data).len() as u64;
        Ok(())
    }
    fn sync(&mut self, _: u64) -> std::io::Result<()> {
        Ok(())
    }
    fn read_all(&mut self, _: u64, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.clear();
        Ok(())
    }
    fn remove(&mut self, file: u64) -> std::io::Result<()> {
        self.files.retain(|&f| f != file);
        Ok(())
    }
}

/// A runtime that drops sends; a flush is durable when asked.
#[derive(Default)]
struct Sink {
    sync: bool,
}

impl Host for Sink {
    fn send(&mut self, _: NodeId, batch: Batch) {
        black_box(batch);
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn apply(&mut self, a: Applied<'_>) {
        black_box(a.data);
    }
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
    fn dropped(&mut self, _: GroupId, _: u64, why: Dropped) {
        panic!("dropped: {why:?}");
    }
    fn config(&mut self, _: ConfigRequest) {}
    fn fault(&mut self, _: GroupId, _: Index, err: SealError) {
        panic!("fault: {err:?}");
    }
    fn change_refused(&mut self, _: GroupId, why: pscale_raft::ProposeError) {
        panic!("change refused: {why:?}");
    }
    fn parked(&mut self, _: GroupId, _: Index, db: u64) {
        panic!("parked: {db}");
    }
}

struct Leader {
    node: Node<NullDisk, Prod>,
    sink: Sink,
    replica: Replica,
    now: u64,
    next_key: u64,
}

impl Leader {
    fn new() -> Self {
        let mut s = Settings::new();
        s.raft = Config::new(1, GROUP);
        s.store.file_bytes = 8 << 20;
        let mut node = Node::open(1, NullDisk::default(), Prod::new(), s, Entropy::new(1)).unwrap();
        node.create_group(
            GROUP,
            Membership::new([1]),
            0,
            Some(pscale_blob::Version::new("1")),
        );
        let mut l = Self {
            node,
            sink: Sink::default(),
            replica: Replica::new(pscale_txn::Settings::default(), GROUP),
            now: 0,
            next_key: 0,
        };
        for _ in 0..1_100 {
            let mut h = l.replica.host(&mut l.sink);
            l.node.tick(&mut h);
            l.drain();
        }
        assert_eq!(l.node.raft(GROUP).unwrap().role(), Role::Leader);
        assert!(l.replica.engine().is_some(), "serving");
        l
    }

    fn drain(&mut self) {
        while std::mem::take(&mut self.sink.sync) {
            let mut h = self.replica.host(&mut self.sink);
            self.node.synced(&mut h).unwrap();
        }
        self.replica.observe(&self.node);
    }

    /// One window: `TXNS` single-row transactions, committed and acknowledged.
    fn window(&mut self, value: &[u8]) {
        self.now += 1_000_000;
        self.replica.advance(SimTime::from_nanos(self.now));
        for _ in 0..TXNS {
            let mut key = [0u8; 16];
            key[..8].copy_from_slice(&DBS[0].to_be_bytes());
            key[8..].copy_from_slice(&(self.next_key % 10_000).to_be_bytes());
            self.next_key += 1;
            let e = self.replica.engine().expect("serving");
            let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
            assert_eq!(e.write(id, &key, Some(value), false), Ok(Step::Done(())));
            let c = self.replica.commit(id, &mut self.node, &mut self.sink);
            assert!(matches!(c, Ok(Commit::Pending(_))));
        }
        let mut h = self.replica.host(&mut self.sink);
        self.node.close_windows(&mut h);
        self.drain();
        assert_eq!(
            black_box(self.replica.take_acked()).len(),
            TXNS,
            "all acknowledged"
        );
        let commit = self.node.raft(GROUP).unwrap().commit();
        let mut h = self.replica.host(&mut self.sink);
        self.node.purge(&mut h, GROUP, commit);
        self.drain();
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
            key[..8].copy_from_slice(&DBS[0].to_be_bytes());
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
    let mut l = Leader::new();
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
