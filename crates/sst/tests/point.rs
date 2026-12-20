//! Point reads and opens against the model, with request counts (AC-20, AC-21, AC-25, AC-26).

mod common;

use bytes::Bytes;
use common::*;
use proptest::prelude::*;
use pscale_sst::block::{Block, TARGET_BLOCK};
use pscale_sst::codec::{self, Codec};
use pscale_sst::index;
use pscale_sst::read::{MemObject, RangeRead};
use pscale_sst::reader::{self, Lookup};
use pscale_sst::{KeyRange, Kind, RangeTombstone, Sst, WriterOptions};

fn found(l: Lookup) -> Option<Vec<u8>> {
    match l {
        Lookup::Found { value, .. } => Some(value.to_vec()),
        _ => None,
    }
}

fn codec() -> impl Strategy<Value = Codec> {
    prop_oneof![Just(Codec::None), Just(Codec::Lz4), Just(Codec::Zstd)]
}

proptest! {
    #![proptest_config(config(64))]

    /// AC-20: every key, present or absent, at every timestamp, answers as the model does.
    #[test]
    fn point_reads_match_the_model(rows in rows(300, 40), tombs in tombs(4), c in codec()) {
        let (m, bytes) = build(&rows, &tombs, small_opts(c));
        let mut model = Model::default();
        model.add_rows(&rows);
        model.tombs = tombs.clone();
        let obj = MemObject(bytes);
        let sst = Sst::new(&m);
        let mut keys: Vec<Vec<u8>> = rows.iter().map(|r| r.0.clone()).collect();
        keys.extend([vec![], vec![0], vec![5, 5, 5, 5, 5, 5], vec![2, 9]]);
        keys.dedup();
        for k in &keys {
            for t in [0, 1, 7, 15, 20, 39, 40, u64::MAX] {
                let got = pollster::block_on(sst.get(&obj, k, t)).unwrap();
                prop_assert_eq!(found(got), model.get(k, t), "key {:?} at {}", k, t);
            }
        }
    }
}

/// AC-20: a row put at its range tombstone's own timestamp survives (truncate then insert in one
/// transaction); one older is hidden.
#[test]
fn a_put_at_the_tombstones_own_timestamp_survives() {
    let rows = vec![
        (b"a".to_vec(), 10, Kind::Put, b"new".to_vec()),
        (b"b".to_vec(), 9, Kind::Put, b"old".to_vec()),
    ];
    let tombs = [RangeTombstone {
        start: b"a".to_vec(),
        end: b"z".to_vec(),
        ts: 10,
    }];
    let (m, bytes) = build(&rows, &tombs, WriterOptions::default());
    let obj = MemObject(bytes);
    let sst = Sst::new(&m);
    assert_eq!(
        found(pollster::block_on(sst.get(&obj, b"a", 10)).unwrap()),
        Some(b"new".to_vec())
    );
    assert_eq!(
        pollster::block_on(sst.get(&obj, b"b", 10)).unwrap(),
        Lookup::Deleted {
            ts: 10,
            range: true
        }
    );
    assert_eq!(
        found(pollster::block_on(sst.get(&obj, b"b", 9)).unwrap()),
        Some(b"old".to_vec())
    );
}

/// AC-21: blocks stay within 32 KiB unless one entry is larger, and never cross the boundary
/// prefix.
#[test]
fn blocks_respect_their_size_and_the_boundary_prefix() {
    let mut rows = Vec::new();
    for db in 0u8..4 {
        for i in 0u32..900 {
            let v = vec![i as u8; (i as usize * 37) % 700];
            rows.push((vec![db, 0, (i >> 8) as u8, i as u8], 5, Kind::Put, v));
        }
    }
    rows.push((vec![9, 0, 0, 0], 5, Kind::Put, vec![1; 100_000]));
    let opts = WriterOptions {
        boundary_len: 2,
        codec: Codec::Lz4,
        ..WriterOptions::default()
    };
    let (m, bytes) = build(&rows, &[], opts);
    let obj = MemObject(bytes);
    let mut seen = 0;
    for p in &m.index {
        let part = reader_bytes(&obj, p.handle.offset, p.handle.len);
        for b in index::decode_partition(
            codec::open(&part, 1 << 22).unwrap().bytes(),
            16,
            m.data_end(),
        )
        .unwrap()
        {
            let env = reader_bytes(&obj, b.handle.offset, b.handle.len);
            let opened = codec::open(&env, 1 << 22).unwrap();
            let payload = opened.bytes();
            assert!(
                payload.len() <= TARGET_BLOCK || b.entries == 1,
                "block of {} bytes",
                payload.len()
            );
            let mut it = Block::parse(payload).unwrap().iter();
            assert!(it.advance().unwrap());
            let first = it.entry().key[..2].to_vec();
            assert_eq!(
                first,
                b.last_key[..2].to_vec(),
                "a block spans two boundary prefixes"
            );
            seen += b.entries as usize;
        }
    }
    assert_eq!(seen, rows.len());
}

fn reader_bytes(obj: &MemObject, offset: u64, len: u32) -> Bytes {
    pollster::block_on(obj.read_range(offset, len)).unwrap()
}

/// AC-25: a present key costs three reads in three rounds, also when its versions straddle a
/// block and a partition edge; an absent key almost always one; outside the range or clip, none.
#[test]
fn point_reads_make_at_most_three_dependent_reads() {
    let mut rows = Vec::new();
    for i in 0u32..20_000 {
        rows.push((
            format!("key{i:06}").into_bytes(),
            7,
            Kind::Put,
            vec![b'v'; 180],
        ));
    }
    // 400 versions of one key: they span several blocks and index partitions.
    let hot: Vec<_> = (1..=400u64)
        .rev()
        .map(|ts| {
            (
                b"key010000x".to_vec(),
                ts,
                Kind::Put,
                ts.to_be_bytes().repeat(100),
            )
        })
        .collect();
    let at = rows
        .iter()
        .position(|r| r.0.as_slice() > b"key010000x".as_slice())
        .unwrap();
    rows.splice(at..at, hot);
    let opts = WriterOptions {
        index_partition: 300,
        ..WriterOptions::default()
    };
    let (m, bytes) = build(&rows, &[], opts);
    assert!(m.index.len() > 3, "the test needs several index partitions");
    assert!(
        m.index
            .iter()
            .filter(|p| p.last_key == b"key010000x")
            .count()
            >= 1,
        "no partition edge inside the hot key"
    );
    let obj = object(&bytes);
    let sst = Sst::new(&m);
    for i in (0..20_000u32).step_by(97) {
        obj.reset();
        let got = pollster::block_on(sst.get(&obj, format!("key{i:06}").as_bytes(), 9)).unwrap();
        assert!(found(got).is_some());
        assert_eq!((obj.counts().rounds, obj.counts().ranges), (3, 3));
    }
    for ts in [400u64, 333, 250, 123, 2, 1] {
        obj.reset();
        let got = pollster::block_on(sst.get(&obj, b"key010000x", ts)).unwrap();
        assert_eq!(found(got), Some(ts.to_be_bytes().repeat(100)));
        assert_eq!(obj.counts().rounds, 3, "straddling versions at ts {ts}");
    }
    let mut one = 0;
    for i in 0..10_000u32 {
        obj.reset();
        let got =
            pollster::block_on(sst.get(&obj, format!("key{:06}a", i * 2).as_bytes(), 9)).unwrap();
        assert_eq!(got, Lookup::Absent);
        assert!(obj.counts().rounds <= 3);
        one += usize::from(obj.counts().rounds <= 1);
    }
    assert!(
        one >= 9_900,
        "{one} of 10000 absent keys stopped at the filter"
    );
    obj.reset();
    assert_eq!(
        pollster::block_on(sst.get(&obj, b"zzz", 9)).unwrap(),
        Lookup::Absent
    );
    let clipped = Sst {
        meta: &m,
        clip: KeyRange::new(b"key000000", b"key000100"),
    };
    assert_eq!(
        pollster::block_on(clipped.get(&obj, b"key000200", 9)).unwrap(),
        Lookup::Absent
    );
    assert_eq!(obj.counts().rounds, 0);
}

/// AC-25: a newer SST holding only a range tombstone hides an older SST's version, at no read.
#[test]
fn a_newer_range_tombstone_hides_an_older_sst_version() {
    let (old, old_bytes) = build(
        &[(b"k".to_vec(), 5, Kind::Put, b"v".to_vec())],
        &[],
        WriterOptions::default(),
    );
    let tomb = RangeTombstone {
        start: b"a".to_vec(),
        end: b"z".to_vec(),
        ts: 8,
    };
    let (new, new_bytes) = build(&[], &[tomb], WriterOptions::default());
    let (o, n) = (object(&old_bytes), object(&new_bytes));
    let from_new = pollster::block_on(Sst::new(&new).get(&n, b"k", 9)).unwrap();
    let from_old = pollster::block_on(Sst::new(&old).get(&o, b"k", 9)).unwrap();
    assert_eq!(n.counts().rounds, 0);
    assert!(
        from_new.rank() > from_old.rank(),
        "the tombstone wins the merge"
    );
    assert!(matches!(from_old, Lookup::Found { .. }));
    // Before the tombstone, the version shows.
    assert_eq!(
        pollster::block_on(Sst::new(&new).get(&n, b"k", 7)).unwrap(),
        Lookup::Absent
    );
}

/// AC-26: an SST opens from the object alone with one suffix read, or two when the top index
/// outgrows it, and yields the writer's top index.
#[test]
fn open_reads_one_suffix_or_two_reads() {
    let rows: Vec<_> = (0..3_000u32)
        .map(|i| (format!("{i:08}").into_bytes(), 1, Kind::Put, vec![3; 50]))
        .collect();
    let (m, bytes) = build(&rows, &[], WriterOptions::default());
    let obj = object(&bytes);
    assert_eq!(pollster::block_on(reader::open(&obj)).unwrap(), m);
    assert_eq!(obj.counts().rounds, 1);
    assert!(obj.counts().largest <= 16 * 1024);
    let opts = WriterOptions {
        block_size: 64,
        index_partition: 64,
        filter_keys: 4,
        ..WriterOptions::default()
    };
    let (big, bytes) = build(&rows, &[], opts);
    let obj = object(&bytes);
    assert_eq!(pollster::block_on(reader::open(&obj)).unwrap(), big);
    assert_eq!(
        obj.counts().rounds,
        2,
        "a top index over 16 KiB takes a second read"
    );
    // A tiny object (shorter than the suffix) still opens in one read.
    let (tiny, bytes) = build(&[], &[], WriterOptions::default());
    let obj = object(&bytes);
    assert_eq!(pollster::block_on(reader::open(&obj)).unwrap(), tiny);
    assert!(pollster::block_on(reader::open(&MemObject(Bytes::from_static(b"short")))).is_err());
}

/// Prefix filters answer for whole prefixes, and other lengths are never ruled out.
#[test]
fn prefix_filters_rule_out_absent_prefixes() {
    let rows: Vec<_> = (0..200u32)
        .map(|i| (vec![1, (i % 7) as u8, i as u8], 1, Kind::Put, vec![]))
        .collect();
    let mut rows = rows;
    rows.sort();
    rows.dedup_by(|a, b| a.0 == b.0);
    let (m, bytes) = build(&rows, &[], small_opts(Codec::None));
    let obj = MemObject(bytes);
    let sst = Sst::new(&m);
    for p in 0u8..7 {
        assert!(pollster::block_on(sst.may_contain_prefix(&obj, &[1, p])).unwrap());
    }
    let absent = (10u8..60)
        .filter(|&p| !pollster::block_on(sst.may_contain_prefix(&obj, &[1, p])).unwrap())
        .count();
    assert!(
        absent >= 45,
        "only {absent} of 50 absent prefixes ruled out"
    );
    assert!(pollster::block_on(sst.may_contain_prefix(&obj, &[1])).unwrap());
}
