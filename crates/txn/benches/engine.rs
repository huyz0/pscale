//! The engine's hot paths: a single-key transaction (begin, write, commit,
//! durable) and a point read in a transaction, at each isolation level.
//! Reports time (criterion); allocations per operation are measured and
//! asserted against a budget, since a commit record owns its key and value.
//!
//! `write_tapped` is the write transaction with an index on the table, which takes its commits
//! every 1,000th (decision OQ-78). With `PSCALE_TXN_LOOP=<n>` the bench runs `n` write
//! transactions and exits, for an instruction count under callgrind; with `PSCALE_TXN_TAP=1`
//! those with an index, and with `=others` those in a bucket with 1,000 indexes on other tables.

use std::alloc::System;
use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use pscale_bucket::Tap;
use pscale_clock::Timestamp;
use pscale_sim::SimTime;
use pscale_sst::KeyRange;
use pscale_txn::{
    Added, BeginOptions, CommitLog, CommitRecord, Current, Engine, Isolation, Laid, LockMode,
    Settings, SheetWriter, Step,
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

/// Write transactions one after another, their rows taken by an index if there is one.
struct Writes {
    e: Engine,
    tap: Option<Tap>,
    others: Vec<Tap>,
    done: u64,
}

impl Writes {
    fn new(indexed: bool, others: u32) -> Self {
        let mut e = loaded();
        let tap = indexed.then(|| {
            let mut tap = e.tap(KeyRange::all(), 0, 64 << 20).unwrap();
            while !e.copy(&mut tap) {}
            while !tap.take().unwrap().is_empty() {}
            tap
        });
        let other = |i: u32| {
            // Half lie before the table and half after it.
            let table = if i < others / 2 { b"tbl0" } else { b"tbl2" };
            let of = |i: u32| [&table[..], &i.to_be_bytes()].concat();
            let range = KeyRange {
                start: of(i),
                end: Some(of(i + 1)),
            };
            e.tap(range, 0, 64 << 20).unwrap()
        };
        let others = (0..others).map(other).collect();
        Self {
            e,
            tap,
            others,
            done: 0,
        }
    }

    fn one(&mut self) {
        self.done += 1;
        self.e.advance(SimTime::from_nanos(self.done * 1_000));
        let opts = BeginOptions::new(Isolation::ReadCommitted);
        let t = self.e.begin(opts);
        let key = key(self.done * 7_919 % KEYS);
        self.e.write(t, &key, Some(&[2; 100]), false).unwrap();
        black_box(self.e.commit(t, &mut Discard).unwrap());
        self.e.on_durable(t);
        if let Some(tap) = &mut self.tap
            && self.done.is_multiple_of(1_000)
        {
            black_box(tap.take().unwrap());
        }
    }
}

fn tapped(c: &mut Criterion) {
    let mut w = Writes::new(true, 0);
    // The write transaction's: the copy of its row takes none of its own.
    per_op("tapped write txn", 6, || w.one());
    c.bench_function("engine/write_tapped", |b| b.iter(|| w.one()));
    let mut w = Writes::new(false, 1_000);
    per_op("write txn beside taps", 6, || w.one());
    c.bench_function("engine/write_beside_1000_taps", |b| b.iter(|| w.one()));
    assert!(w.others.iter().all(|t| t.bytes() == 0));
}

fn bench(c: &mut Criterion) {
    let var = |name| std::env::var(name).ok();
    if let Some(n) = var("PSCALE_TXN_LOOP").and_then(|v| v.parse().ok()) {
        let mut w = match var("PSCALE_TXN_TAP").as_deref() {
            None => Writes::new(false, 0),
            Some("others") => Writes::new(false, 1_000),
            Some(_) => Writes::new(true, 0),
        };
        for _ in 0..n {
            w.one();
        }
        std::process::exit(0);
    }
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
        per_op("read txn", 5, &mut read_txn);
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
        // The lists of keys and writes, the memtable version; the key's place is one freed before.
        per_op("write txn", 6, &mut write_txn);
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
        // Two buffered writes and three locks.
        per_op("dml txn", 11, &mut dml_txn);
        c.bench_function(&format!("engine/dml_txn/{iso:?}"), |b| b.iter(&mut dml_txn));
    }
}

/// The rows of a table that nobody else sees and as many entries of its index, in one
/// transaction, in order: in sheets, as writes that only it knows, and as others.
fn filled(c: &mut Criterion) {
    let mut g = c.benchmark_group("engine/fill");
    g.sample_size(20);
    let ways = [
        ("sheets", None),
        ("fresh", Some(true)),
        ("derived", Some(false)),
    ];
    for (rows, (how, fresh)) in [KEYS, 20 * KEYS]
        .into_iter()
        .flat_map(|n| ways.map(|w| (n, w)))
    {
        g.throughput(Throughput::Elements(2 * rows));
        g.bench_function(format!("{how}/{rows}"), |b| {
            let new = || Engine::new(Settings::default(), Timestamp::ZERO);
            let fill = |mut e: Engine| {
                let t = e.begin(BeginOptions::new(Isolation::ReadCommitted));
                let mut sheet = SheetWriter::default();
                let put = |e: &mut Engine, sheet: &mut SheetWriter| {
                    let full = Arc::new(sheet.take().expect("rows"));
                    assert_eq!(e.write_sheet(t, &full), Ok(Laid::Whole));
                };
                for (table, value) in [(1, &[1; 60][..]), (2, &[])] {
                    for i in 0..rows {
                        // A key of 16 bytes would be the mark of a dropped index.
                        let mut long = [0; 24];
                        long[..16].copy_from_slice(&key(table));
                        long[16..].copy_from_slice(&i.to_be_bytes());
                        let key = long;
                        match fresh {
                            None if sheet.push(&key, value) == Added::Yes => {}
                            None => {
                                put(&mut e, &mut sheet);
                                sheet.push(&key, value);
                            }
                            Some(true) => assert!(e.write_fresh(t, &key, value).unwrap()),
                            Some(false) => e.write_derived(t, &key, Some(value)).unwrap(),
                        }
                    }
                    if fresh.is_none() {
                        put(&mut e, &mut sheet);
                    }
                }
                black_box(e.commit(t, &mut Discard).unwrap());
                e.on_durable(t);
                e
            };
            b.iter_batched(new, fill, BatchSize::PerIteration);
        });
    }
}

criterion_group!(benches, bench, tapped, key_share, filled);
criterion_main!(benches);
