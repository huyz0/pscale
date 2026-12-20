//! Partition sizes, the top index and the writer's memory at size, and deterministic bytes
//! (AC-24, AC-31).

mod common;

use common::*;
use pscale_sst::codec::Codec;
use pscale_sst::{EntryRef, Kind, SstWriter, WriterOptions};

fn row(i: u32, x: &mut u64) -> (Vec<u8>, Vec<u8>) {
    let v: Vec<u8> = (0..184)
        .map(|_| {
            *x ^= *x << 13;
            *x ^= *x >> 7;
            *x ^= *x << 17;
            (*x % 251) as u8
        })
        .collect();
    (format!("t1/{i:010}").into_bytes(), v)
}

/// AC-24, AC-31: 64 MiB of 200-byte rows: every index and filter partition is at most 64 KiB,
/// the top index at most 4 KiB, and the writer never holds more than 4% of the data in finished
/// partitions on top of a fixed 3 MiB for the block, index and filter partitions in progress.
#[test]
fn partitions_top_index_and_writer_memory_stay_bounded_at_64_mib() {
    let opts = WriterOptions {
        codec: Codec::None,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(std::io::sink(), opts, Col7).unwrap();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut most = 0usize;
    let n = 64 * 1024 * 1024 / 190;
    for i in 0..n {
        let (k, v) = row(i, &mut x);
        w.add(EntryRef {
            key: &k,
            ts: 9,
            kind: Kind::Put,
            value: &v,
        })
        .unwrap();
        if i % 512 == 0 {
            most = most.max(w.held());
        }
    }
    most = most.max(w.held());
    let (m, _) = w.finish().unwrap();
    assert!(m.data_bytes >= 64 * 1024 * 1024);
    for p in &m.index {
        assert!(
            p.handle.len <= 64 * 1024,
            "index partition of {}",
            p.handle.len
        );
    }
    for p in &m.filters {
        assert!(
            p.handle.len <= 64 * 1024,
            "filter partition of {}",
            p.handle.len
        );
    }
    let mut top = Vec::new();
    m.encode(&mut top);
    assert!(top.len() <= 4096, "top index of {} bytes", top.len());
    let allowed = m.data_bytes as usize / 25 + 3 * 1024 * 1024;
    assert!(
        most <= allowed,
        "writer held {most} bytes, allowed {allowed}"
    );
}

/// AC-31: equal entries and options give identical bytes, for every codec.
#[test]
fn equal_inputs_give_identical_bytes() {
    let mut x = 7u64;
    let rows: Vec<Row> = (0..5_000u32)
        .map(|i| {
            let (k, v) = row(i, &mut x);
            (k, 4, Kind::Put, v[..(i as usize % 184)].to_vec())
        })
        .collect();
    for codec in [Codec::None, Codec::Lz4, Codec::Zstd] {
        let opts = WriterOptions {
            codec,
            prefix_lens: vec![3],
            ..WriterOptions::default()
        };
        let (m1, a) = build(&rows, &[], opts.clone());
        let (m2, b) = build(&rows, &[], opts);
        assert_eq!(a, b, "{codec:?}");
        assert_eq!(m1, m2);
    }
}
