//! Damage detection and filter quality (AC-22, AC-23).

mod common;

use bytes::Bytes;
use common::*;
use pscale_sst::codec::Codec;
use pscale_sst::merge;
use pscale_sst::meta::HEADER_LEN;
use pscale_sst::reader::{self, Lookup};
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Result, Sst};

/// Everything a cold reader can learn from the object: open, every key's lookup, a full scan.
fn read_all(bytes: Bytes, probes: &[Vec<u8>]) -> Result<(Vec<Lookup>, Vec<merge::Version>)> {
    pollster::block_on(async {
        let obj = mem(&bytes);
        let m = reader::open(&obj, keys(), SST_ID).await?;
        let sst = Sst::new(&m, keys());
        let mut lookups = Vec::new();
        for k in probes {
            lookups.push(sst.get(&obj, k, u64::MAX).await?);
        }
        let mut scan = Scan::plan(&sst, &obj, &ScanSpec::new(KeyRange::all(), u64::MAX)).await?;
        let mut versions = Vec::new();
        while let Some(blocks) = scan.next_round(&sst, &obj).await? {
            for b in &blocks {
                merge::block_versions(b, &mut versions)?;
            }
        }
        Ok((lookups, versions))
    })
}

/// AC-22: every single-byte flip of a small SST is caught: outside the unread header it makes
/// the read fail, and inside the header it changes nothing.
#[test]
fn every_flipped_byte_is_an_error_or_harmless() {
    for codec in [Codec::None, Codec::Lz4] {
        let rows: Vec<Row> = (0..60u32)
            .map(|i| {
                (
                    key(DB, &[b'k', (i / 3) as u8]),
                    9 - u64::from(i % 3),
                    if i % 7 == 6 { Kind::Delete } else { Kind::Put },
                    if i % 7 == 6 {
                        vec![]
                    } else {
                        vec![i as u8; 30]
                    },
                )
            })
            .collect();
        let tombs = [RangeTombstone {
            start: key(DB, &[b'k', 4]),
            end: key(DB, &[b'k', 6]),
            ts: 8,
        }];
        let (_, clean) = build(&rows, &tombs, small_opts(codec));
        let keys: Vec<Vec<u8>> = (0..22u8).map(|i| key(DB, &[b'k', i])).collect();
        let want = read_all(clean.clone(), &keys).unwrap();
        assert!(want.0.iter().any(|l| matches!(l, Lookup::Found { .. })));
        for i in 0..clean.len() {
            let mut bad = clean.to_vec();
            bad[i] ^= 0x41;
            match read_all(Bytes::from(bad), &keys) {
                Err(_) => assert!(
                    i >= HEADER_LEN,
                    "the header is never read, yet byte {i} failed"
                ),
                Ok(got) => {
                    assert!(
                        i < HEADER_LEN,
                        "{codec:?}: flip at byte {i} of {} went unnoticed",
                        clean.len()
                    );
                    assert_eq!(got, want);
                }
            }
        }
    }
}

fn fpr(n: usize, prefix: bool) -> (f64, f64) {
    let hash = |i: usize, tag: &str| {
        let k = format!("{tag}{i:010}");
        if prefix {
            ribbon::prefix_hash(k.as_bytes())
        } else {
            ribbon::key_hash(k.as_bytes())
        }
    };
    let mut s = ribbon::Scratch::default();
    s.hashes.extend((0..n).map(|i| hash(i, "in")));
    let mut out = Vec::new();
    ribbon::build(&mut s, &mut out);
    let f = Filter::parse(&out).unwrap();
    assert!(
        (0..n).all(|i| f.may_contain(hash(i, "in"))),
        "a false negative at n = {n}"
    );
    let probes = 1_000_000;
    let fp = (0..probes)
        .filter(|&i| f.may_contain(hash(i, "out")))
        .count();
    (fp as f64 / probes as f64, out.len() as f64 * 8.0 / n as f64)
}

/// AC-23: no false negatives; at most 1% false positives over a million absent keys; at most
/// 7.6 bits per key from 10⁵ keys; for whole keys and for prefixes.
#[test]
fn ribbon_filters_meet_their_rate_and_size() {
    for prefix in [false, true] {
        for n in [10_000, 100_000, 1_000_000] {
            let (rate, bits) = fpr(n, prefix);
            assert!(
                rate <= 0.010,
                "n = {n}, prefix = {prefix}: false-positive rate {rate}"
            );
            if n >= 100_000 {
                assert!(bits <= 7.6, "n = {n}: {bits} bits per key");
            }
        }
    }
}
