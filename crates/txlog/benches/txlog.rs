//! The commit path's hot work per group-commit window of 100 records of 200 bytes over three
//! databases, with the production cipher (module-chosen nonces): sealing the window, opening
//! it on apply, and a one-voter group's whole round on a node (submit, close, Raft, the log
//! store's append and flush to a disk that keeps nothing, apply). Reports time (criterion); allocations per window are
//! measured and asserted against a budget.

use std::alloc::System;
use std::collections::BTreeMap;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_crypto::Key;
use pscale_crypto::module::ModuleAead;
use pscale_raft::{Config, Index, Membership, NodeId, Role, Term};
use pscale_sim::{Entropy, LogDisk};
use pscale_txlog::{
    Applied, Batch, Ciphers, ConfigRequest, Dropped, GroupId, Host, Node, SealError, Sealer,
    Settings,
};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const RECORDS: usize = 100;
const RECORD_BYTES: usize = 200;
const DBS: [u64; 3] = [11, 12, 13];
const GROUP: GroupId = 1;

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

fn records() -> Vec<(u64, Vec<u8>)> {
    (0..RECORDS)
        .map(|i| (DBS[i % DBS.len()], vec![i as u8; RECORD_BYTES]))
        .collect()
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

/// A runtime that drops sends and counts applies; a flush is durable when asked.
#[derive(Default)]
struct Sink {
    sync: bool,
    applied: usize,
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
        self.applied += 1;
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

/// A node leading a one-voter group.
fn leader() -> (Node<NullDisk, Prod>, Sink) {
    let mut s = Settings::new();
    s.raft = Config::new(1, GROUP);
    s.store.file_bytes = 8 << 20;
    let mut n = Node::open(1, NullDisk::default(), Prod::new(), s, Entropy::new(1)).unwrap();
    n.create_group(
        GROUP,
        Membership::new([1]),
        0,
        Some(pscale_blob::Version::new("1")),
    );
    let mut h = Sink::default();
    for _ in 0..1_000 {
        n.tick(&mut h);
        drain(&mut n, &mut h);
        if n.raft(GROUP).unwrap().role() == Role::Leader {
            break;
        }
    }
    assert_eq!(n.raft(GROUP).unwrap().role(), Role::Leader);
    for _ in 0..100 {
        n.tick(&mut h);
        drain(&mut n, &mut h);
    }
    (n, h)
}

fn drain(n: &mut Node<NullDisk, Prod>, h: &mut Sink) {
    while std::mem::take(&mut h.sync) {
        n.synced(h).unwrap();
    }
}

fn per_window(label: &str, budget: usize, mut f: impl FnMut()) {
    // Warm up: reused buffers reach their working size first.
    for _ in 0..16 {
        f();
    }
    let region = Region::new(GLOBAL);
    for _ in 0..1_000 {
        f();
    }
    let n = region.change().allocations;
    assert!(
        n <= budget * 1_000,
        "{label}: {n} allocations per 1,000 windows, budget {budget} per window"
    );
}

fn bench(c: &mut Criterion) {
    let recs = records();
    let mut g = c.benchmark_group("txlog");
    g.throughput(Throughput::Elements(RECORDS as u64));

    let mut sealer = Sealer::new(Prod::new());
    let mut out = Vec::new();
    let mut index = 0;
    let mut seal = || {
        index += 1;
        out.clear();
        sealer
            .seal(
                GROUP,
                1,
                index,
                recs.len(),
                |o| (recs[o as usize].0, &recs[o as usize].1[..]),
                &mut out,
            )
            .unwrap();
        black_box(&out);
    };
    per_window("txlog/seal_window", 6, &mut seal);
    g.bench_function("seal_window", |b| b.iter(&mut seal));

    let mut sealed = Vec::new();
    sealer
        .seal(
            GROUP,
            1,
            7,
            recs.len(),
            |o| (recs[o as usize].0, &recs[o as usize].1[..]),
            &mut sealed,
        )
        .unwrap();
    let mut open = || {
        let mut n = 0;
        sealer
            .open(GROUP, 1, 7, &sealed, |_, _, d| {
                black_box(d);
                n += 1;
            })
            .unwrap();
        assert_eq!(n, RECORDS);
    };
    per_window("txlog/open_window", 6, &mut open);
    g.bench_function("open_window", |b| b.iter(&mut open));

    let (mut node, mut h) = leader();
    let mut round = || {
        let before = h.applied;
        for (db, r) in &recs {
            node.submit(&mut h, GROUP, *db, r).unwrap();
        }
        node.close_windows(&mut h);
        drain(&mut node, &mut h);
        assert_eq!(
            h.applied - before,
            RECORDS,
            "the window committed and applied"
        );
        let commit = node.raft(GROUP).unwrap().commit();
        node.purge(&mut h, GROUP, commit);
        drain(&mut node, &mut h);
    };
    per_window("txlog/leader_window", 20, &mut round);
    g.bench_function("leader_window", |b| b.iter(&mut round));
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
