//! Reads over files of many shapes, warm: how many versions a row has and which of them is read,
//! how many L0 files lie over the run, how many rows are deleted; and reads whose blocks are not
//! in memory. Time a row; `view.rs` asserts allocations.
//!
//! `PSCALE_SHAPE_LOOP=<shape>:<get|absent|scan>:<n>` runs one of them n times and exits, for a
//! profile.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_blob::block_on;
use pscale_bucket::{At, Cursor, View};
use pscale_sst::codec::Codec;
use pscale_sst::{KeyRange, WriterOptions};

#[path = "../tests/common/mod.rs"]
mod common;
use common::{Row, World, key, ts};

struct Shape {
    name: &'static str,
    keys: u32,
    /// Versions of every key in the run, at 10, 20 and so on.
    versions: u64,
    /// Newer files, each with every 50th key.
    l0: u32,
    /// One key in so many is deleted, by the newest version of it.
    deleted: Option<u32>,
    /// The snapshot read.
    at: u64,
    /// The cache holds a few blocks only, and blocks have this codec.
    cold: Option<Codec>,
}

const PLAIN: Shape = Shape {
    name: "plain",
    keys: 200_000,
    versions: 1,
    l0: 0,
    deleted: None,
    at: u64::MAX,
    cold: None,
};

const SHAPES: [Shape; 10] = [
    PLAIN,
    Shape {
        name: "versions_4_newest",
        keys: 100_000,
        versions: 4,
        ..PLAIN
    },
    Shape {
        name: "versions_30_newest",
        keys: 20_000,
        versions: 30,
        ..PLAIN
    },
    Shape {
        name: "versions_30_oldest",
        keys: 20_000,
        versions: 30,
        at: 10,
        ..PLAIN
    },
    Shape {
        name: "l0_2",
        l0: 2,
        ..PLAIN
    },
    Shape {
        name: "l0_12",
        l0: 12,
        ..PLAIN
    },
    Shape {
        name: "deleted_half",
        deleted: Some(2),
        ..PLAIN
    },
    Shape {
        name: "cold_lz4",
        cold: Some(Codec::Lz4),
        ..PLAIN
    },
    Shape {
        name: "cold_zstd",
        cold: Some(Codec::Zstd),
        ..PLAIN
    },
    Shape {
        name: "cold_plain",
        cold: Some(Codec::None),
        ..PLAIN
    },
];
const READS: u32 = 1_000;

/// A row of 100 bytes, half of it words that repeat.
fn value(k: u32, t: u64) -> Vec<u8> {
    let mut x = u64::from(k) << 20 | t;
    let mut v = Vec::with_capacity(104);
    while v.len() < 100 {
        x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (x >> 29);
        v.extend_from_slice(b"city");
        v.extend(x.to_le_bytes()[..4].iter().map(|b| b'0' + b % 10));
    }
    v.truncate(100);
    v
}

struct Bench {
    shape: &'static Shape,
    w: World,
    v: Arc<View>,
    at: u32,
}

impl Bench {
    fn new(shape: &'static Shape) -> Self {
        let mut w = World::new(32 * 1024);
        w.writer = WriterOptions {
            boundary_len: 12,
            codec: shape.cold.unwrap_or(Codec::Lz4),
            ..WriterOptions::default()
        };
        let row = |k: u32, t: u64| -> Row { (key(1, 1, k * 2), t, Some(value(k, t))) };
        let mut rows = Vec::new();
        for k in 0..shape.keys {
            if shape.deleted.is_some_and(|n| k % n == 1) {
                rows.push((key(1, 1, k * 2), shape.versions * 10 + 1, None));
            }
            rows.extend((1..=shape.versions).map(|v| row(k, v * 10)));
        }
        w.file(1, &rows, &KeyRange::all());
        for i in 0..shape.l0 {
            let t = 1_000 + u64::from(i);
            let rows: Vec<Row> = (i..shape.keys).step_by(50).map(|k| row(k, t)).collect();
            w.file(0, &rows, &KeyRange::all());
        }
        let cache = if shape.cold.is_some() {
            w.cache()
        } else {
            w.roomy_cache()
        };
        let v = Arc::new(View::new(
            Arc::new(w.manifest.clone()),
            &cache,
            w.keys.clone(),
        ));
        Bench { shape, w, v, at: 0 }
    }

    fn get(&mut self, odd: u32) {
        for _ in 0..READS {
            self.at = self.at.wrapping_add(1);
            let k = u64::from(self.at.wrapping_mul(2_654_435_761)) * u64::from(self.shape.keys);
            let key = key(1, 1, (k >> 32) as u32 * 2 + odd);
            let read = self.v.get(&key, ts(self.shape.at));
            let got = block_on(&self.w.time, read).unwrap();
            assert_eq!(got.is_some(), odd == 0);
            black_box(got);
        }
    }

    fn scan(&mut self) {
        let mut c = Cursor::new(self.v.clone(), KeyRange::all(), ts(self.shape.at));
        let mut n = 0;
        loop {
            match c.advance().unwrap() {
                At::Row => {
                    black_box(c.row());
                    n += 1;
                    c.run(None, |k, page, at| {
                        black_box((k.get(), &page[at]));
                        n += 1;
                        true
                    })
                    .unwrap();
                }
                At::Fill => block_on(&self.w.time, c.fill()).unwrap(),
                At::End => break,
            }
        }
        assert!(n >= self.shape.keys / 2);
    }

    fn run(&mut self, what: &str) {
        match what {
            "get" => self.get(0),
            "absent" => self.get(1),
            _ => self.scan(),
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
        b.run("scan");
        for what in ["get", "absent", "scan"] {
            let rows = if what == "scan" { shape.keys } else { READS };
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
