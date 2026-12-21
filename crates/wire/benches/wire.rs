//! Benchmarks of the wire hot paths: encoding a 2,048-row batch to `DataRow`
//! text and binary, a prepared statement's round trip through `Connection`
//! with a constant engine, and splitting a pipeline of frames. Allocation
//! counts are asserted in `tests/alloc.rs`.
//!
//! `PSCALE_WIRE_LOOP=<name>:<n>` runs one benchmark's body `n` times and
//! nothing else, for `scripts/wire-baseline.sh` to count instructions under
//! callgrind: two runs with different `n` give the cost of one iteration.

use std::hint::black_box;

use criterion::{Criterion, Throughput};
use pscale_wire::frontend::{self, Header};
use pscale_wire::rows::{Batch, encode};
use pscale_wire::testkit::{ConstService, CountingRandom, ROWS, Table, logged_in, message, now};
use pscale_wire::{DEFAULT_MAX_MESSAGE, Format};

/// What a `PQexecPrepared` of statement `s` sends, binary result.
fn round_trip() -> Vec<u8> {
    let mut v = message(b'B', b"\0s\0\0\0\0\0\0\x01\0\x01");
    v.extend(message(b'D', b"P\0"));
    v.extend(message(b'E', b"\0\0\0\0\0"));
    v.extend(message(b'S', b""));
    v
}

/// 1,000 `Bind` + `Execute` pairs and a `Sync`.
fn pipeline() -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..1000 {
        v.extend(message(
            b'B',
            b"p\0s\0\0\x01\0\x01\0\x01\0\0\0\x04\0\0\0\x07\0\x01\0\x01",
        ));
        v.extend(message(b'E', b"p\0\0\0\0\0"));
    }
    v.extend(message(b'S', b""));
    v
}

fn split(buf: &[u8]) -> usize {
    let mut pos = 0;
    let mut n = 0;
    while let Header::Frame { tag, len } = frontend::header(&buf[pos..], DEFAULT_MAX_MESSAGE) {
        let msg = frontend::decode(tag, &buf[pos + 5..pos + 5 + len]);
        black_box(&msg);
        n += usize::from(msg.is_ok());
        pos += 5 + len;
    }
    n
}

/// One benchmark: a name and a body that runs it once.
type Body<'a> = Box<dyn FnMut() + 'a>;

fn main() {
    let table = Table::default();
    let columns = table.columns();
    let batch = Batch {
        columns: &columns,
        rows: ROWS,
        selection: None,
    };
    let mut text_out = Vec::new();
    let mut binary_out = Vec::new();

    let svc = ConstService::default();
    let mut rng = CountingRandom(0);
    let mut conn = logged_in(&svc, &mut rng, "postgres", "secret");
    let mut io = Vec::new();
    conn.feed(&message(b'P', b"s\0SELECT 1\0\0\0"));
    now(conn.process(&svc, &mut rng, &mut io)).expect("parse");
    let trip = round_trip();
    let frames = pipeline();

    let mut benches: Vec<(&str, Option<Throughput>, Body<'_>)> = vec![
        (
            "rows/encode_text_2048",
            Some(Throughput::Elements(ROWS as u64)),
            Box::new(|| {
                text_out.clear();
                black_box(encode(&mut text_out, black_box(&batch), &[Format::Text; 4]));
            }),
        ),
        (
            "rows/encode_binary_2048",
            Some(Throughput::Elements(ROWS as u64)),
            Box::new(|| {
                binary_out.clear();
                black_box(encode(
                    &mut binary_out,
                    black_box(&batch),
                    &[Format::Binary; 4],
                ));
            }),
        ),
        (
            "session/extended_roundtrip",
            None,
            Box::new(|| {
                io.clear();
                conn.feed(black_box(&trip));
                black_box(now(conn.process(&svc, &mut rng, &mut io)).expect("round trip"));
            }),
        ),
        (
            "frame/decode_pipeline",
            Some(Throughput::Bytes(frames.len() as u64)),
            Box::new(|| {
                black_box(split(black_box(&frames)));
            }),
        ),
    ];

    if let Ok(spec) = std::env::var("PSCALE_WIRE_LOOP") {
        let (name, n) = spec.split_once(':').expect("PSCALE_WIRE_LOOP=<name>:<n>");
        let n: u64 = n.parse().expect("a count");
        let (_, _, body) = benches
            .iter_mut()
            .find(|b| b.0 == name)
            .expect("a benchmark name");
        body(); // warm: buffers grown, as in the measured loop
        for _ in 0..n {
            body();
        }
        return;
    }

    let mut c = Criterion::default().configure_from_args();
    for (name, throughput, body) in &mut benches {
        let mut group = c.benchmark_group(name.split('/').next().unwrap_or(name));
        if let Some(t) = throughput {
            group.throughput(t.clone());
        }
        group.bench_function(name.split('/').nth(1).unwrap_or(name), |b| {
            b.iter(&mut *body)
        });
        group.finish();
    }
    c.final_summary();
}
