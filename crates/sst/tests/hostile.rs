//! Bytes crafted to pass every CRC but lie about lengths, offsets and counts: the reader must
//! refuse them, never panic or reserve memory they do not justify. And the writer refuses what
//! its reader would refuse.

mod common;

use bytes::Bytes;
use common::*;
use pscale_sst::codec::{Codec, put_varint};
use pscale_sst::entry::MAX_KEY;
use pscale_sst::index::Handle;
use pscale_sst::manifest::{HeatHint, SstSet};
use pscale_sst::meta::{self, FOOTER_LEN, SstMeta};
use pscale_sst::read::MemObject;
use pscale_sst::reader;
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::zone::NoZones;
use pscale_sst::{Error, KeyRange, Kind, RangeTombstone, Sst, SstWriter, WriterOptions};

/// An object of `len` bytes ending in a footer that names `top` and claims `object_len`.
fn with_footer(len: usize, top: Handle, object_len: u64) -> Bytes {
    let mut v = vec![0u8; len - FOOTER_LEN];
    v.extend_from_slice(&meta::footer(top, object_len));
    Bytes::from(v)
}

#[test]
fn a_footer_whose_handle_wraps_is_refused() {
    let top = Handle {
        offset: u64::MAX - 835,
        len: 1000,
    };
    let obj = MemObject(with_footer(200, top, 200));
    assert!(pollster::block_on(reader::open(&obj)).is_err());
    let past = Handle {
        offset: 100,
        len: 1_000_000,
    };
    let obj = MemObject(with_footer(200, past, 1_000_136));
    assert!(pollster::block_on(reader::open(&obj)).is_err());
}

/// A real SST's top index with one field changed (to be re-encoded, so any CRC would hold).
fn forged(edit: impl FnOnce(&mut SstMeta)) -> (SstMeta, Bytes) {
    let rows: Vec<Row> = (0..500u32)
        .map(|i| (format!("{i:05}").into_bytes(), 3, Kind::Put, vec![1; 40]))
        .collect();
    let (mut m, bytes) = build(&rows, &[], small_opts(Codec::None));
    edit(&mut m);
    (m, bytes)
}

#[test]
fn top_indexes_with_handles_outside_their_region_are_refused() {
    for bad in [
        Handle { offset: 3, len: 10 },
        Handle {
            offset: u64::MAX - 1,
            len: 10,
        },
        Handle { offset: 20, len: 0 },
    ] {
        let (m, _) = forged(|m| m.index[0].handle = bad);
        let mut payload = Vec::new();
        m.encode(&mut payload);
        assert!(SstMeta::decode(&payload).is_err(), "{bad:?}");
        let (m, _) = forged(|m| m.filters[0].handle = bad);
        let mut payload = Vec::new();
        m.encode(&mut payload);
        assert!(SstMeta::decode(&payload).is_err(), "{bad:?}");
    }
    let (m, _) = forged(|m| m.data_bytes = m.object_len);
    let mut payload = Vec::new();
    m.encode(&mut payload);
    assert!(SstMeta::decode(&payload).is_err());
}

#[test]
fn huge_counts_are_refused_before_anything_is_reserved() {
    let (m, _) = forged(|_| {});
    // Find the index count by re-encoding with no index partitions, then claim 2^40 of them.
    let mut empty = m.clone();
    empty.index.clear();
    empty.filters.clear();
    let mut head = Vec::new();
    empty.encode(&mut head);
    let cut = head.len() - 3; // three zero counts: index, filters, tombstones
    let mut lie = head[..cut].to_vec();
    put_varint(&mut lie, 1 << 40);
    lie.extend_from_slice(&[0; 32]);
    assert!(matches!(SstMeta::decode(&lie), Err(Error::Corrupt(_))));
}

#[test]
fn block_handles_outside_the_data_are_refused_by_reads_and_scans() {
    // An SST whose top index claims less data than there is: its index partitions then name
    // blocks past the data region, which a reader must refuse rather than read.
    let rows: Vec<Row> = (0..500u32)
        .map(|i| (format!("{i:05}").into_bytes(), 3, Kind::Put, vec![1; 40]))
        .collect();
    let (mut m, bytes) = build(&rows, &[], small_opts(Codec::None));
    m.data_bytes = 10;
    let obj = MemObject(bytes);
    let sst = Sst::new(&m);
    assert!(pollster::block_on(sst.get(&obj, b"00400", 9)).is_err());
    let planned = pollster::block_on(Scan::plan(&sst, &obj, &ScanSpec::new(KeyRange::all(), 9)));
    assert!(planned.is_err());
}

#[test]
fn the_writer_refuses_keys_its_reader_would_refuse() {
    let big = WriterOptions {
        index_partition: 2 * 1024 * 1024,
        ..WriterOptions::default()
    };
    assert!(
        SstWriter::new(Vec::new(), big, NoZones).is_err(),
        "a partition the reader would refuse"
    );
    let big = WriterOptions {
        filter_keys: 2 * 1024 * 1024,
        ..WriterOptions::default()
    };
    assert!(SstWriter::new(Vec::new(), big, NoZones).is_err());
    let mut w = SstWriter::new(Vec::new(), WriterOptions::default(), NoZones).unwrap();
    let long = RangeTombstone {
        start: vec![b'a'; MAX_KEY + 1],
        end: b"b".to_vec(),
        ts: 1,
    };
    assert!(matches!(w.add_tombstone(long), Err(Error::Corrupt(_))));
    let max = RangeTombstone {
        start: vec![b'a'; MAX_KEY],
        end: b"b".to_vec(),
        ts: 1,
    };
    w.add_tombstone(max).unwrap();
    let (m, out) = w.finish().unwrap();
    assert_eq!(
        pollster::block_on(reader::open(&MemObject(Bytes::from(out)))).unwrap(),
        m
    );
    let set = SstSet {
        heat: vec![HeatHint {
            range: KeyRange::new(&[1; MAX_KEY + 1], &[2]),
            weight: 1,
        }],
        ..SstSet::default()
    };
    assert!(matches!(set.encode(), Err(Error::TooLarge(_))));
    let set = SstSet {
        drops: vec![RangeTombstone {
            start: vec![1],
            end: vec![2; MAX_KEY + 1],
            ts: 1,
        }],
        ..SstSet::default()
    };
    assert!(matches!(set.encode(), Err(Error::TooLarge(_))));
    let at_max = SstSet {
        heat: vec![HeatHint {
            range: KeyRange::new(&[1; MAX_KEY], &[2]),
            weight: 1,
        }],
        ..SstSet::default()
    };
    assert_eq!(SstSet::decode(&at_max.encode().unwrap()).unwrap(), at_max);
}
