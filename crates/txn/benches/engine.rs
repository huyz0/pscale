//! The engine's hot paths: a single-key transaction (begin, write, commit,
//! durable) and a point read in a transaction, at each isolation level.
//! Reports time (criterion); allocations per operation are measured and
//! asserted against a budget, since a commit record owns its key and value.

use std::alloc::System;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pscale_clock::Timestamp;
use pscale_sim::SimTime;
use pscale_txn::{
    BeginOptions, CommitLog, CommitRecord, Current, Engine, Isolation, LockMode, Settings, Step,
};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const KEYS: u64 = 10_000;

struct Discard;

impl CommitLog for Discard {
    fn append(&mut self, record: &CommitRecord) {
        black_box(record);
    }
}

fn key(i: u64) -> [u8; 16] {
    let mut k = [0u8; 16];
    k[..8].copy_from_slice(b"tbl1/pk/");
    k[8..].copy_from_slice(&i.to_be_bytes());
    k
}

fn loaded() -> Engine {
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    let t = e.begin(BeginOptions::new(Isolation::ReadCommitted));
    for i in 0..KEYS {
        e.write(t, &key(i), Some(&[1; 100]), false).unwrap();
    }
    e.commit(t, &mut Discard).unwrap();
    e.on_durable(t);
    e
}

fn per_op(label: &str, budget: usize, mut f: impl FnMut()) {
    let region = Region::new(GLOBAL);
    for _ in 0..1_000 {
        f();
    }
    let n = region.change().allocations;
    assert!(
        n <= budget * 1_000,
        "{label}: {} allocations per operation, budget {budget}",
        n / 1_000
    );
}

/// `FOR KEY SHARE` of a row that others updated 2,000 times since the view, its key untouched:
/// a parent row that is hot, under a foreign key check.
fn key_share(c: &mut Criterion) {
    let mut e = loaded();
    let t = e.begin(BeginOptions::new(Isolation::RepeatableRead));
    let view = e.view(t).unwrap();
    for i in 0..2_000u64 {
        e.advance(SimTime::from_nanos(i * 1_000));
        let u = e.begin(BeginOptions::new(Isolation::ReadCommitted));
        e.write(u, &key(1), Some(&[2; 100]), false).unwrap();
        // One row of the table moved: the engine has moves to look through.
        if i == 0 {
            e.note_move(u, &key(2), &key(2)).unwrap();
        }
        e.commit(u, &mut Discard).unwrap();
        e.on_durable(u);
    }
    let mut lock = || {
        let r = e.lock_current(t, view, &key(1), LockMode::KeyShare);
        assert!(matches!(r, Ok(Step::Done(Current::Same))));
    };
    // The first takes the lock; each one after finds it held.
    lock();
    per_op("key share", 2, &mut lock);
    c.bench_function("engine/key_share/2000_updates", |b| b.iter(&mut lock));
}

fn bench(c: &mut Criterion) {
    for iso in [
        Isolation::ReadCommitted,
        Isolation::RepeatableRead,
        Isolation::Serializable,
    ] {
        let mut e = loaded();
        let mut i = 0u64;
        let mut now = 0u64;
        let mut read_txn = || {
            i = (i + 7_919) % KEYS;
            now += 1_000;
            e.advance(SimTime::from_nanos(now));
            let t = e.begin(BeginOptions::new(iso));
            black_box(e.read(t, &key(i)).unwrap());
            black_box(e.commit(t, &mut Discard).unwrap());
        };
        // A transaction map node, SIREAD entries at SERIALIZABLE.
        per_op("read txn", 8, &mut read_txn);
        c.bench_function(&format!("engine/read_txn/{iso:?}"), |b| {
            b.iter(&mut read_txn)
        });

        let mut e = loaded();
        let mut write_txn = || {
            i = (i + 7_919) % KEYS;
            now += 1_000;
            e.advance(SimTime::from_nanos(now));
            let t = e.begin(BeginOptions::new(iso));
            e.write(t, &key(i), Some(&[2; 100]), false).unwrap();
            black_box(e.commit(t, &mut Discard).unwrap());
            e.on_durable(t);
        };
        // Buffered key and value, lock entry, pending index, the memtable version.
        per_op("write txn", 24, &mut write_txn);
        c.bench_function(&format!("engine/write_txn/{iso:?}"), |b| {
            b.iter(&mut write_txn)
        });

        // What a one-row UPDATE and INSERT ask of the engine: the table's lock, the row
        // where the view saw it, the new version, a unique key.
        let mut e = loaded();
        let mut next = KEYS;
        let mut dml_txn = || {
            i = (i + 7_919) % KEYS;
            next += 1;
            now += 1_000;
            e.advance(SimTime::from_nanos(now));
            let t = e.begin(BeginOptions::new(iso));
            e.lock_object(t, b"tbl1", LockMode::Share).unwrap();
            let view = e.view(t).unwrap();
            let k = key(i);
            black_box(e.lock_current(t, view, &k, LockMode::NoKeyUpdate).unwrap());
            e.write(t, &k, Some(&[2; 100]), false).unwrap();
            black_box(e.insert_unique(t, &key(next), &[3; 100], None).unwrap());
            black_box(e.commit(t, &mut Discard).unwrap());
            e.on_durable(t);
        };
        // Two buffered writes and three locks, each with its own key copies.
        per_op("dml txn", 60, &mut dml_txn);
        c.bench_function(&format!("engine/dml_txn/{iso:?}"), |b| b.iter(&mut dml_txn));
    }
}

criterion_group!(benches, bench, key_share);
criterion_main!(benches);
