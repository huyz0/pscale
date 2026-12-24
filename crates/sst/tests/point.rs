//! Point reads and opens against the model, with request counts (AC-20, AC-21, AC-25, AC-26).

mod common;

use bytes::Bytes;
use common::*;
use proptest::prelude::*;
use pscale_sst::block::{Block, TARGET_BLOCK};
use pscale_sst::codec::Codec;
use pscale_sst::crypt::SectionKind;
use pscale_sst::index;
use pscale_sst::meta::SstMeta;
use pscale_sst::read::MemObject;
use pscale_sst::source::Memo;
use pscale_sst::{KeyRange, Kind, RangeTombstone, Sst, Uncached, WriterOptions};
use pscale_sst::{Lookup, reader};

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
    fn point_reads_match_the_model(
        rows in rows(300, 40), tombs in tombs(4), c in codec(), head_tables in any::<bool>(),
    ) {
        let (m, bytes) = build(&rows, &tombs, WriterOptions { head_tables, ..small_opts(c) });
        let mut model = Model::default();
        model.add_rows(&rows);
        model.tombs = tombs.clone();
        let obj = mem(&bytes);
        let sst = Sst::new(&m, keys());
        let mut keys: Vec<Vec<u8>> = rows.iter().map(|r| r.0.clone()).collect();
        keys.extend([vec![], vec![0], in_db(&[5, 5, 5, 5, 5, 5]), in_db(&[2, 9]), key(9, &[1])]);
        keys.dedup();
        for k in &keys {
            for t in [0, 1, 7, 15, 20, 39, 40, u64::MAX] {
                let got = pollster::block_on(sst.get(&obj, k, t)).unwrap();
                prop_assert_eq!(found(got), model.get(k, t), "key {:?} at {}", k, t);
            }
        }
        // The same for the keys of each database together, in either order.
        let asked: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
        // A gap is of keys without any version here, and ends at the first entry.
        let memo = Memo::new(Uncached(MemObject(bytes.clone())));
        for run in asked.chunk_by(|a, b| a < b && a.get(..8) == b.get(..8)) {
            for from in 0..run.len() {
                let (run, any) = (&run[from..], |k: &&[u8]| rows.iter().any(|r| r.0 == *k));
                let cold = sst.gap(&memo, run).unwrap();
                pollster::block_on(sst.get_many(&memo, run, u64::MAX, &mut usize::MAX.clone(), &vec![true; run.len()])).unwrap();
                let warm = sst.gap(&memo, run).unwrap();
                let first = rows.iter().map(|r| &r.0[..]).filter(|k| *k >= run[0]).min();
                let want = run.iter().take_while(|k| first.is_none_or(|f| **k < f)).count();
                prop_assert!(!run[..want].iter().any(any));
                prop_assert!(cold.is_none_or(|n| n == 0 || n == want));
                let warm = warm.expect("all of it was read");
                prop_assert!(warm == want || warm == 0 && !tombs.is_empty());
            }
        }
        let turned: Vec<&[u8]> = asked.iter().rev().copied().collect();
        for some in [asked, turned].iter().flat_map(|a| a.chunk_by(|a, b| a.get(..8) == b.get(..8))) {
            for t in [0, 1, 7, 15, 20, 39, 40, u64::MAX] {
                let want: Vec<_> = some.iter().map(|k| model.get(k, t)).collect();
                let mut full = usize::MAX;
                let memo = Memo::new(Uncached(MemObject(bytes.clone())));
                for (room, known) in [(usize::MAX, false), (700, false), (usize::MAX, true), (700, true)] {
                    let known = &vec![known; some.len()][..];
                    let mut at = 0;
                    while at < some.len() {
                        // At hand is what was read before.
                        for l in sst.at_hand(&memo, &some[at..], t, &mut full, known).unwrap().into_iter().enumerate() {
                            if let (i, Some(l)) = l {
                                prop_assert_eq!(&found(l), &want[at + i]);
                            }
                        }
                        let mut left = room;
                        let got = pollster::block_on(sst.get_many(&memo, &some[at..], t, &mut left, known)).unwrap();
                        prop_assert!(!got.is_empty() && left <= room);
                        prop_assert!(room < usize::MAX || got.len() == some.len());
                        for l in got {
                            prop_assert_eq!(&found(l), &want[at]);
                            at += 1;
                        }
                    }
                }
            }
        }
    }

    /// AC-290: the entries of some ranges read together are the model's, of as many ranges as
    /// it says, whatever part of the file is the reader's to see.
    #[test]
    fn ranges_read_together_match_the_model(
        rows in rows(300, 40), c in codec(), head_tables in any::<bool>(),
        cuts in proptest::collection::btree_set(proptest::collection::vec(0u8..6, 0..4), 2..30),
        clip in proptest::collection::vec(proptest::collection::vec(0u8..6, 0..3), 2),
        room in prop_oneof![Just(usize::MAX), 0usize..300], blocks in prop_oneof![Just(usize::MAX), Just(700)],
    ) {
        let (m, bytes) = build(&rows, &[], WriterOptions { head_tables, ..small_opts(c) });
        let mut model = Model::default();
        model.add_rows(&rows);
        let obj = mem(&bytes);
        let clip = KeyRange::new(&key(DB, &clip[0]), &key(DB, &clip[1]));
        // Every other gap between two cuts.
        let cuts: Vec<_> = cuts.iter().map(|k| key(DB, k)).collect();
        let ranges: Vec<_> = cuts.chunks_exact(2).map(|w| KeyRange::new(&w[0], &w[1])).collect();
        for clip in [KeyRange::all(), clip] {
            let mut sst = Sst::new(&m, keys());
            sst.clip = clip.clone();
            for t in [0, 7, 20, u64::MAX] {
                let few = pollster::block_on(sst.few(&obj, &ranges, t, (room, blocks))).unwrap();
                prop_assert!(few.whole() <= ranges.len());
                let known = &ranges[..few.whole()];
                let of = |k: &[u8]| clip.contains(k) && known.iter().any(|r| r.contains(k));
                let mut want: Vec<_> = rows.iter().map(|r| r.0.clone()).filter(|k| of(k)).collect();
                want.sort();
                want.dedup();
                want.retain(|k| rows.iter().any(|r| r.0 == *k && r.1 <= t));
                let got: Vec<_> = (0..).map_while(|i| few.get(i)).filter(|e| of(e.key)).collect();
                prop_assert_eq!(got.iter().map(|e| e.key.to_vec()).collect::<Vec<_>>(), want);
                for e in got {
                    prop_assert_eq!(e.value.map(<[u8]>::to_vec), model.get(e.key, t));
                    prop_assert!(rows.iter().any(|r| r.0 == e.key && r.1 == e.ts));
                }
            }
        }
    }
}

/// AC-290: without room for them no more is read than the block that the first range begins in.
#[test]
fn a_range_of_several_blocks_waits_for_room() {
    let rows: Vec<_> = (0..20u8)
        .map(|k| (key(DB, &[k]), 1, Kind::Put, vec![k; 600]))
        .collect();
    let opts = WriterOptions {
        index_partition: 4096,
        ..small_opts(Codec::None)
    };
    let (m, bytes) = build(&rows, &[], opts);
    let (obj, sst) = (mem(&bytes), Sst::new(&m, keys()));
    let range = |a, b| KeyRange::new(&key(DB, &[a]), &key(DB, &[b]));
    let whole = |ranges: &[KeyRange], blocks| {
        let few = sst.few(&obj, ranges, 9, (usize::MAX, blocks));
        pollster::block_on(few).unwrap().whole()
    };
    // The first lies between two rows, in one block; the others go on to the next block.
    let between = KeyRange::new(&key(DB, &[3, 1]), &key(DB, &[4]));
    let ranges = [between, range(7, 8), range(12, 13)];
    assert_eq!(whole(&ranges, usize::MAX), 3);
    assert_eq!([whole(&ranges, 0), whole(&ranges[1..], 0)], [1, 0]);
}

/// AC-20: a row put at its range tombstone's own timestamp survives (truncate then insert in one
/// transaction); one older is hidden.
#[test]
fn a_put_at_the_tombstones_own_timestamp_survives() {
    let rows = vec![
        (key(DB, b"a"), 10, Kind::Put, b"new".to_vec()),
        (key(DB, b"b"), 9, Kind::Put, b"old".to_vec()),
    ];
    let tombs = [RangeTombstone {
        start: key(DB, b"a"),
        end: key(DB, b"z"),
        ts: 10,
    }];
    let (m, bytes) = build(&rows, &tombs, WriterOptions::default());
    let obj = mem(&bytes);
    let sst = Sst::new(&m, keys());
    assert_eq!(
        found(pollster::block_on(sst.get(&obj, &key(DB, b"a"), 10)).unwrap()),
        Some(b"new".to_vec())
    );
    assert_eq!(
        pollster::block_on(sst.get(&obj, &key(DB, b"b"), 10)).unwrap(),
        Lookup::Deleted {
            ts: 10,
            range: true
        }
    );
    assert_eq!(
        found(pollster::block_on(sst.get(&obj, &key(DB, b"b"), 9)).unwrap()),
        Some(b"old".to_vec())
    );
}

/// AC-21: blocks stay within 32 KiB unless one entry is larger, and never cross the boundary
/// prefix; they ask for head tables only if the writer is to give them any.
#[test]
fn blocks_respect_their_size_and_the_boundary_prefix() {
    let mut rows = Vec::new();
    for db in 1u64..4 {
        for t in 0u8..2 {
            for i in 0u32..600 {
                let v = vec![i as u8; (i as usize * 37) % 700];
                rows.push((key(db, &[t, 0, (i >> 8) as u8, i as u8]), 5, Kind::Put, v));
            }
        }
    }
    rows.push((key(9, &[0, 0, 0, 0]), 5, Kind::Put, vec![1; 100_000]));
    for head_tables in [true, false] {
        let opts = WriterOptions {
            head_tables,
            boundary_len: 9,
            codec: Codec::Lz4,
            ..WriterOptions::default()
        };
        let (m, bytes) = build(&rows, &[], opts);
        let (mut seen, mut tables) = (0, 0);
        for row in &m.dbs {
            let section = section_of(&m, &bytes, keys(), row.db_id);
            for p in &section.index {
                let part =
                    open_part(&m, &bytes, keys(), row.db_id, SectionKind::Index, p.handle).unwrap();
                for b in index::decode_partition(&part, row.data_start, row.data_end).unwrap() {
                    let payload =
                        open_part(&m, &bytes, keys(), row.db_id, SectionKind::Block, b.handle)
                            .unwrap();
                    assert!(
                        payload.len() <= TARGET_BLOCK || b.entries == 1,
                        "block of {} bytes",
                        payload.len()
                    );
                    // Its page is as long as its index entry says, table included.
                    let room = pscale_sst::block::room(&payload);
                    assert_eq!(payload.len() + room, b.size as usize);
                    tables += usize::from(room > 0);
                    let mut it = Block::parse(&payload).unwrap().iter();
                    assert!(it.advance().unwrap());
                    let first = it.entry().key[..9].to_vec();
                    assert_eq!(
                        first,
                        b.last_key[..9].to_vec(),
                        "a block spans two boundary prefixes"
                    );
                    seen += b.entries as usize;
                }
            }
        }
        assert_eq!(seen, rows.len());
        assert_eq!(tables > 0, head_tables, "{tables} tables");
    }
}

fn k(i: u32) -> Vec<u8> {
    key(DB, format!("key{i:06}").as_bytes())
}

/// 20,000 rows and 400 versions of one hot key that span blocks and index partitions.
fn hot_rows() -> Vec<common::Row> {
    let mut rows: Vec<common::Row> = (0..20_000u32)
        .map(|i| (k(i), 7, Kind::Put, vec![b'v'; 180]))
        .collect();
    let hot_key = key(DB, b"key010000x");
    let hot: Vec<_> = (1..=400u64)
        .rev()
        .map(|ts| (hot_key.clone(), ts, Kind::Put, ts.to_be_bytes().repeat(100)))
        .collect();
    let at = rows.iter().position(|r| r.0 > hot_key).unwrap();
    rows.splice(at..at, hot);
    rows
}

/// Checks AC-25's counts for one build: `present` reads for a present key.
fn check_counts(m: &SstMeta, bytes: &Bytes, present: u64) {
    let obj = object(bytes);
    let sst = Sst::new(m, keys());
    for i in (0..20_000u32).step_by(97) {
        obj.0.reset();
        let got = pollster::block_on(sst.get(&obj, &k(i), 9)).unwrap();
        assert!(found(got).is_some());
        assert_eq!(
            (obj.0.counts().rounds, obj.0.counts().ranges),
            (present, present)
        );
    }
    for ts in [400u64, 333, 250, 123, 2, 1] {
        obj.0.reset();
        let got = pollster::block_on(sst.get(&obj, &key(DB, b"key010000x"), ts)).unwrap();
        assert_eq!(found(got), Some(ts.to_be_bytes().repeat(100)));
        assert_eq!(
            obj.0.counts().rounds,
            present,
            "straddling versions at ts {ts}"
        );
    }
    let mut one = 0;
    for i in 0..10_000u32 {
        obj.0.reset();
        let absent = key(DB, format!("key{:06}a", i * 2).as_bytes());
        let got = pollster::block_on(sst.get(&obj, &absent, 9)).unwrap();
        assert_eq!(got, Lookup::Absent);
        assert!(obj.0.counts().rounds <= present);
        one += usize::from(obj.0.counts().rounds <= 1);
    }
    assert!(
        one >= 9_900,
        "{one} of 10000 absent keys stopped at the filter"
    );
    obj.0.reset();
    let other = key(DB + 1, b"key000001");
    assert_eq!(
        pollster::block_on(sst.get(&obj, &other, 9)).unwrap(),
        Lookup::Absent
    );
    let clipped = Sst {
        meta: m,
        clip: KeyRange::new(&k(0), &k(100)),
        keys: keys(),
    };
    assert_eq!(
        pollster::block_on(clipped.get(&obj, &k(200), 9)).unwrap(),
        Lookup::Absent
    );
    assert_eq!(
        obj.0.counts().rounds,
        0,
        "another database or outside the clip"
    );
}

/// AC-25: a present key of a small database costs two reads in two rounds (region, block), also
/// when its versions straddle a block and a partition edge; an absent key almost always one;
/// another database or outside the clip, none.
#[test]
fn a_small_database_reads_in_two() {
    let opts = WriterOptions {
        index_partition: 300,
        ..WriterOptions::default()
    };
    let (m, bytes) = build(&hot_rows(), &[], opts);
    let row = m.row(DB).unwrap();
    assert!(row.is_small() && row.large.is_none());
    let section = section_of(&m, &bytes, keys(), DB);
    assert!(
        section.index.len() > 3,
        "the test needs several index partitions"
    );
    assert!(
        section
            .index
            .iter()
            .any(|p| p.last_key == key(DB, b"key010000x")),
        "no partition edge inside the hot key"
    );
    check_counts(&m, &bytes, 2);
}

/// AC-25: a large database's section rides in `SstMeta`, so its present key costs three reads
/// (filter, index, block) and an absent key one.
#[test]
fn a_large_database_reads_in_three() {
    let opts = WriterOptions {
        index_partition: 300,
        filter_keys: 16,
        ..WriterOptions::default()
    };
    let (m, bytes) = build(&hot_rows(), &[], opts);
    let row = m.row(DB).unwrap();
    assert!(
        !row.is_small() && row.large.is_some(),
        "meta_len {}",
        row.meta_len
    );
    check_counts(&m, &bytes, 3);
}

/// AC-25: a newer SST holding only a range tombstone for a database hides an older SST's
/// version, at one read of that database's region.
#[test]
fn a_newer_range_tombstone_hides_an_older_sst_version() {
    let (old, old_bytes) = build(
        &[(key(DB, b"k"), 5, Kind::Put, b"v".to_vec())],
        &[],
        WriterOptions::default(),
    );
    let tomb = RangeTombstone {
        start: key(DB, b"a"),
        end: key(DB, b"z"),
        ts: 8,
    };
    let (new, new_bytes) = build(&[], &[tomb], WriterOptions::default());
    assert!(new.row(DB).unwrap().has_tombstones());
    let (o, n) = (object(&old_bytes), object(&new_bytes));
    let from_new = pollster::block_on(Sst::new(&new, keys()).get(&n, &key(DB, b"k"), 9)).unwrap();
    let from_old = pollster::block_on(Sst::new(&old, keys()).get(&o, &key(DB, b"k"), 9)).unwrap();
    assert_eq!(n.0.counts().rounds, 1);
    assert!(
        from_new.rank() > from_old.rank(),
        "the tombstone wins the merge"
    );
    assert!(matches!(from_old, Lookup::Found { .. }));
    // Before the tombstone, the version shows.
    assert_eq!(
        pollster::block_on(Sst::new(&new, keys()).get(&n, &key(DB, b"k"), 7)).unwrap(),
        Lookup::Absent
    );
}

/// AC-26: an SST opens from the object alone with one suffix read, or two when the directory
/// outgrows it, and yields the writer's directory; a changed directory fails its MAC.
#[test]
fn open_reads_one_suffix_or_two_reads() {
    let rows: Vec<_> = (0..3_000u32)
        .map(|i| {
            (
                key(DB, format!("{i:08}").as_bytes()),
                1,
                Kind::Put,
                vec![3; 50],
            )
        })
        .collect();
    let (m, bytes) = build(&rows, &[], WriterOptions::default());
    let obj = object(&bytes);
    assert_eq!(
        pollster::block_on(reader::open(&obj, keys(), SST_ID)).unwrap(),
        m
    );
    assert_eq!(obj.0.counts().rounds, 1);
    assert!(obj.0.counts().largest <= 16 * 1024);
    // 600 databases: a directory over 16 KiB.
    let rows: Vec<_> = (0..600u64)
        .map(|db| (key(db, b"k"), 1, Kind::Put, vec![3; 5]))
        .collect();
    let (big, bytes) = build(&rows, &[], WriterOptions::default());
    let obj = object(&bytes);
    let opened = pollster::block_on(reader::open(&obj, keys(), SST_ID)).unwrap();
    assert_eq!(opened, big);
    assert_eq!(
        obj.0.counts().rounds,
        2,
        "a directory over 16 KiB takes a second read"
    );
    // A tiny object (shorter than the suffix) still opens in one read.
    let (tiny, bytes) = build(&[], &[], WriterOptions::default());
    let obj = object(&bytes);
    assert_eq!(
        pollster::block_on(reader::open(&obj, keys(), SST_ID)).unwrap(),
        tiny
    );
    let short = Uncached(MemObject(Bytes::from_static(b"short")));
    assert!(pollster::block_on(reader::open(&short, keys(), SST_ID)).is_err());
}

/// Prefix filters answer for whole prefixes, and other lengths are never ruled out.
#[test]
fn prefix_filters_rule_out_absent_prefixes() {
    let rows: Vec<_> = (0..200u32)
        .map(|i| (key(DB, &[1, (i % 7) as u8, i as u8]), 1, Kind::Put, vec![]))
        .collect();
    let mut rows = rows;
    rows.sort();
    rows.dedup_by(|a, b| a.0 == b.0);
    let (m, bytes) = build(&rows, &[], small_opts(Codec::None));
    let obj = mem(&bytes);
    let sst = Sst::new(&m, keys());
    for p in 0u8..7 {
        assert!(pollster::block_on(sst.may_contain_prefix(&obj, &key(DB, &[1, p]))).unwrap());
    }
    let absent = (10u8..60)
        .filter(|&p| !pollster::block_on(sst.may_contain_prefix(&obj, &key(DB, &[1, p]))).unwrap())
        .count();
    assert!(
        absent >= 45,
        "only {absent} of 50 absent prefixes ruled out"
    );
    assert!(pollster::block_on(sst.may_contain_prefix(&obj, &key(DB, &[1]))).unwrap());
    assert!(!pollster::block_on(sst.may_contain_prefix(&obj, &key(DB + 7, &[1, 0]))).unwrap());
}
