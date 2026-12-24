//! Reads of rows of many shapes that are in files, warm, as a transaction runs them: from two
//! integers to a page of text, under an integer or a text key. For each a point read, the same with
//! many keys together, in order and as an index gives them, one of an
//! absent key, a range of 100 rows and a scan, in time per row. `scripts/store-shapes-vs-pg.sh`
//! runs the same on Postgres 17.
//!
//! `PSCALE_SHAPE_LOOP=<shape>:<get|keys|index|absent|range|scan>:<n>` runs one of them n times and exits, for
//! a profile.

use std::hint::black_box;
use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_store::{Chunk, Limits, Settings, Store, Txn};
use pscale_txn::{BeginOptions, Isolation, View};
use tokio::runtime::{Builder, Runtime};

#[path = "../tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../tests/common/mod.rs"]
mod common;
use cell::Cell;
use common::DB;

struct Shape {
    name: &'static str,
    rows: u32,
    value: usize,
    text_key: bool,
}

const fn shape(name: &'static str, rows: u32, value: usize, text_key: bool) -> Shape {
    Shape {
        name,
        rows,
        value,
        text_key,
    }
}

const SHAPES: [Shape; 6] = [
    shape("tiny_8b", 500_000, 8, false),
    shape("small_30b", 500_000, 30, false),
    shape("row_100b", 500_000, 100, false),
    shape("text_key_100b", 300_000, 100, true),
    shape("wide_1k", 60_000, 1_000, false),
    shape("page_7k", 8_000, 7_000, false),
];
/// Reads an iteration makes, or rows of its ranges.
const READS: u32 = 1_000;
const RANGE: u32 = 100;

/// The `i`th of numbers below `n`, in no order a prefetcher knows.
fn spread(i: u32, n: u32) -> u32 {
    ((u64::from(i.wrapping_mul(2_654_435_761)) * u64::from(n)) >> 32) as u32
}

impl Shape {
    /// Rows have the even numbers.
    fn key(&self, k: u32) -> Vec<u8> {
        let mut key = DB.to_be_bytes().to_vec();
        key.extend_from_slice(&[0, 0, 0, 1]);
        if self.text_key {
            key.extend_from_slice(format!("customer-{k:08}@mail.example").as_bytes());
        } else {
            key.extend_from_slice(&k.to_be_bytes());
        }
        key
    }

    fn value(&self, k: u32) -> Vec<u8> {
        // Half of it words that repeat, half digits that do not.
        let mut x = u64::from(k) + 1;
        let mut v = Vec::with_capacity(self.value + 8);
        while v.len() < self.value {
            x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (x >> 29);
            v.extend_from_slice(b"city");
            v.extend(x.to_le_bytes()[..4].iter().map(|b| b'0' + b % 10));
        }
        v.truncate(self.value);
        v
    }
}

struct Bench {
    shape: &'static Shape,
    rt: Runtime,
    t: Txn,
    view: View,
    chunk: Chunk,
    /// The keys read, made before: their making is not measured.
    keys: Vec<Vec<u8>>,
    /// The same, each [`READS`] of them in order.
    sorted: Vec<Vec<u8>>,
    at: usize,
    _store: Store,
}

impl Bench {
    fn new(shape: &'static Shape) -> Self {
        let rt = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let mut cell = Cell::default();
        cell.fold = pscale_fold::Settings::default();
        cell.cache_bytes = 256 << 20;
        let s = cell.open(Settings::default());
        for from in (0..shape.rows).step_by(20_000) {
            let o = BeginOptions::new(Isolation::ReadCommitted);
            let t = s.begin(o, Limits::default()).unwrap();
            for k in from..(from + 20_000).min(shape.rows) {
                t.write(&shape.key(k * 2), Some(&shape.value(k))).unwrap();
            }
            rt.block_on(t.commit()).unwrap();
        }
        cell.clock.jump(Duration::from_secs(16 * 60));
        rt.block_on(s.maintain()).unwrap();
        assert_eq!(s.memory_bytes().unwrap(), 0, "every row is in files");
        let o = BeginOptions::new(Isolation::ReadCommitted);
        let t = s.begin(o, Limits::default()).unwrap();
        let keys: Vec<Vec<u8>> = (0..200_000)
            .map(|i| shape.key(spread(i, shape.rows) * 2))
            .collect();
        let mut sorted = keys.clone();
        (sorted.chunks_mut(READS as usize)).for_each(<[_]>::sort_unstable);
        Self {
            shape,
            rt,
            view: t.view().unwrap(),
            t,
            chunk: Chunk::new(),
            keys,
            sorted,
            at: 0,
            _store: s,
        }
    }

    fn next(&mut self) -> usize {
        self.at = (self.at + 1) % self.keys.len();
        self.at
    }

    fn get(&mut self, absent: bool) {
        for _ in 0..READS {
            let i = self.next();
            // The number after a row's, with the key's last digit or bit changed.
            let last = self.shape.key(0).len() - if self.shape.text_key { 14 } else { 1 };
            self.keys[i][last] ^= u8::from(absent);
        }
        let from = self.at + self.keys.len() - READS as usize + 1;
        let (t, view, keys) = (&self.t, self.view, &self.keys);
        self.rt.block_on(async {
            for i in from..from + READS as usize {
                let read = t.read(view, &keys[i % keys.len()], |v| {
                    v.map(|v| black_box(v).len())
                });
                assert_eq!(read.await.unwrap().is_some(), !absent);
            }
        });
        for i in from..from + READS as usize {
            let i = i % self.keys.len();
            let last = self.shape.key(0).len() - if self.shape.text_key { 14 } else { 1 };
            self.keys[i][last] ^= u8::from(absent);
        }
    }

    /// The same reads with the keys given together: as an index gives them, or `sorted`, as a join
    /// that knows them all does.
    fn many(&mut self, sorted: bool) {
        self.at = (self.at / READS as usize + 1) * READS as usize % self.keys.len();
        let keys = if sorted { &self.sorted } else { &self.keys };
        let keys = &keys[self.at..][..READS as usize];
        let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
        let (t, view, chunk) = (&self.t, self.view, &mut self.chunk);
        self.rt.block_on(async {
            let mut at = 0;
            while at < keys.len() {
                let read = t.read_many(view, &keys[at..], chunk).await.unwrap();
                assert_eq!(chunk.len(), read);
                for i in 0..chunk.len() {
                    black_box(chunk.row(i));
                }
                at += read;
            }
        });
    }

    /// The rows from key number `from` up to `end`.
    fn scan(&mut self, from: u32, end: u32) {
        let (from, end) = (self.shape.key(from), self.shape.key(end));
        let (t, view, chunk) = (&self.t, self.view, &mut self.chunk);
        chunk.restart();
        let rows = self.rt.block_on(async {
            let mut rows = 0;
            loop {
                let r = t.scan(view, Included(&from), Excluded(&end), chunk).await;
                r.unwrap();
                for i in 0..chunk.len() {
                    black_box(chunk.row(i));
                }
                rows += chunk.len();
                if !chunk.more() {
                    return rows;
                }
            }
        });
        assert!(rows > 0);
    }

    fn run(&mut self, what: &str) {
        match what {
            "get" => self.get(false),
            "absent" => self.get(true),
            "keys" => self.many(true),
            "index" => self.many(false),
            // As an index gives them of one value: in order, and there for sure.
            "known" => {
                self.chunk = Chunk::known();
                self.many(true);
                self.chunk = Chunk::new();
            }
            "range" => {
                for _ in 0..READS / RANGE {
                    let from = spread(self.next() as u32, self.shape.rows - RANGE);
                    self.scan(from * 2, (from + RANGE) * 2);
                }
            }
            _ => self.scan(0, self.shape.rows * 2),
        }
    }
}

fn bench(c: &mut Criterion) {
    if let Ok(spec) = std::env::var("PSCALE_SHAPE_LOOP") {
        let mut part = spec.split(':');
        let mut next = || part.next().expect("<shape>:<what>:<n>");
        let (shape, what) = (next(), next());
        let shape = SHAPES.iter().find(|s| s.name == shape).expect("a shape");
        let mut b = Bench::new(shape);
        (0..next().parse::<u64>().expect("a count")).for_each(|_| b.run(what));
        std::process::exit(0);
    }
    for shape in &SHAPES {
        let mut g = c.benchmark_group(shape.name);
        let mut b = Bench::new(shape);
        (0..200).for_each(|_| b.run("get"));
        for what in ["get", "keys", "index", "known", "absent", "range", "scan"] {
            let rows = if what == "scan" { shape.rows } else { READS };
            g.throughput(Throughput::Elements(u64::from(rows)));
            g.bench_function(what, |x| x.iter(|| b.run(what)));
        }
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(12)
        .warm_up_time(Duration::from_millis(200))
        .measurement_time(Duration::from_millis(500));
    targets = bench
}
criterion_main!(benches);
