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
    (key(DB, format!("t1/{i:010}").as_bytes()), v)
}

/// AC-24, AC-31: 64 MiB of 200-byte rows: every index and filter partition is at most 64 KiB,
/// the database section at most 4 KiB, a directory row at most 48 B, and the writer never holds more than 4% of the data in finished
/// partitions on top of a fixed 3 MiB for the block, index and filter partitions in progress.
#[test]
fn partitions_top_index_and_writer_memory_stay_bounded_at_64_mib() {
    let opts = WriterOptions {
        codec: Codec::None,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(Vec::new(), opts, Col7, SST_ID, keys()).unwrap();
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
    let (m, out) = w.finish().unwrap();
    let bytes = bytes::Bytes::from(out);
    assert!(m.data_bytes >= 64 * 1024 * 1024);
    let section = section_of(&m, &bytes, keys(), DB);
    for p in &section.index {
        assert!(
            p.handle.len <= 64 * 1024,
            "index partition of {}",
            p.handle.len
        );
    }
    for p in &section.filters {
        assert!(
            p.handle.len <= 64 * 1024,
            "filter partition of {}",
            p.handle.len
        );
    }
    let row = m.row(DB).unwrap();
    assert!(
        row.section_len <= 4096,
        "section of {} bytes",
        row.section_len
    );
    const { assert!(pscale_sst::meta::ROW_LEN <= 48) };
    let mut dir = Vec::new();
    m.encode_directory(&mut dir);
    let mut empty = m.clone();
    empty.dbs.clear();
    let mut base = Vec::new();
    empty.encode_directory(&mut base);
    assert!(
        dir.len() - base.len() <= 48,
        "a row of {} bytes",
        dir.len() - base.len()
    );
    let allowed = m.data_bytes as usize / 25 + 3 * 1024 * 1024;
    assert!(
        most <= allowed,
        "writer held {most} bytes, allowed {allowed}"
    );
}

/// AC-31, AC-38: equal entries and options give an identical directory and content digest, for
/// every codec and under another keyring, while no two builds share a section's nonce.
#[test]
fn equal_inputs_give_identical_directories_and_digests() {
    let mut x = 7u64;
    let rows: Vec<Row> = (0..5_000u32)
        .map(|i| {
            let (k, v) = row(i, &mut x);
            (k, 4, Kind::Put, v[..(i as usize % 184)].to_vec())
        })
        .collect();
    let (one, other) = (TestKeys::with_seed(1), TestKeys::with_seed(2));
    for codec in [Codec::None, Codec::Lz4, Codec::Zstd] {
        let opts = WriterOptions {
            codec,
            prefix_lens: vec![11],
            ..WriterOptions::default()
        };
        let (m1, a, d1) = build_digest(&one, SST_ID, &rows, &[], opts.clone());
        let (m2, b, d2) = build_digest(&other, SST_ID, &rows, &[], opts);
        let (mut p1, mut p2) = (Vec::new(), Vec::new());
        m1.encode_directory(&mut p1);
        m2.encode_directory(&mut p2);
        assert_eq!(p1, p2, "{codec:?}");
        assert_eq!(d1, d2, "{codec:?}");
        assert_eq!(a.len(), b.len());
        assert_ne!(a, b, "sealed bytes carry fresh nonces");
        let nonces = |bytes: &bytes::Bytes| {
            let mut n = std::collections::BTreeSet::new();
            let s = section_of(&m1, bytes, keys(), DB);
            for p in s
                .index
                .iter()
                .map(|p| p.handle)
                .chain(s.filters.iter().map(|f| f.handle))
            {
                let end = (p.offset + u64::from(p.len)) as usize;
                n.insert(bytes[end - 16..end - 4].to_vec());
            }
            n
        };
        let (n1, n2) = (nonces(&a), nonces(&b));
        assert!(n1.is_disjoint(&n2), "{codec:?}: two builds shared a nonce");
    }
}
