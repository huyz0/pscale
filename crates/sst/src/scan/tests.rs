use super::*;
use crate::index::{self, BlockMeta, Handle};
use crate::zone::{Zone, ZoneTest};
use std::ops::Bound;

#[test]
fn coalescing_merges_small_gaps_and_caps_reads() {
    let k = 1024u64;
    let blocks = [
        (0, 32 * 1024, Action::Read),
        (40 * k, 32 * 1024, Action::Read),
        (10_000 * k, 32 * 1024, Action::KeysOnly),
    ];
    let r = coalesce(&blocks, 0);
    assert_eq!(r.len(), 2, "the gap is clamped up to 64 KiB");
    assert_eq!(r[0].len, 72 * 1024);
    assert_eq!(r[0].blocks[1], (40 * 1024, 32 * 1024, Action::Read));
    assert_eq!(
        coalesce(&blocks, u64::MAX).len(),
        2,
        "clamped down to 4 MiB"
    );
    let run: Vec<_> = (0..300u64)
        .map(|i| (i * 32 * k, 32 * 1024u32, Action::Read))
        .collect();
    let capped = coalesce_capped(&run, DEFAULT_GAP, 3);
    assert!(capped.iter().all(|r| r.blocks.len() <= 3));
    assert_eq!(
        capped.iter().map(|r| r.blocks.len()).sum::<usize>(),
        run.len()
    );
    let r = coalesce(&run, DEFAULT_GAP);
    assert!(r.iter().all(|r| u64::from(r.len) <= MAX_READ));
    assert_eq!(r.len(), 3);
}

fn block(min_ts: u64, flags: u8, lo: &[u8], hi: &[u8]) -> BlockMeta {
    let mut z = Zone::new(1);
    z.observe(Some(lo));
    z.observe(Some(hi));
    BlockMeta {
        last_key: b"k".to_vec(),
        last_ts: 1,
        handle: Handle { offset: 0, len: 1 },
        size: 0,
        entries: 2,
        min_ts,
        max_ts: min_ts,
        flags,
        zones: vec![z],
    }
}

/// Runs `f` over an SST of one row.
fn with_one_row(f: impl FnOnce(&Sst<'_>, &crate::source::Uncached<crate::read::MemObject>)) {
    let keys = crate::testkit::TestKeys::new();
    let mut w = crate::SstWriter::new(
        Vec::new(),
        crate::WriterOptions::default(),
        crate::zone::NoZones,
        1,
        &keys,
    )
    .unwrap();
    let mut k = 1u64.to_be_bytes().to_vec();
    k.push(1);
    w.add(crate::EntryRef {
        key: &k,
        ts: 1,
        kind: crate::Kind::Put,
        value: b"v",
    })
    .unwrap();
    let (meta, bytes) = w.finish().unwrap();
    let obj = crate::source::Uncached(crate::read::MemObject(bytes::Bytes::from(bytes)));
    let sst = Sst::new(&meta, &keys);
    f(&sst, &obj);
}

#[test]
fn windows_are_clamped() {
    let mut spec = ScanSpec::new(KeyRange::all(), 1);
    spec.window = 1_000;
    with_one_row(|sst, obj| {
        let mut scan = pollster::block_on(Scan::plan(sst, obj, &spec)).unwrap();
        assert_eq!(scan.spec.window, MAX_WINDOW);
        assert_eq!(scan.reads().len(), 1);
        let round = pollster::block_on(scan.next_round(sst, obj))
            .unwrap()
            .unwrap();
        assert_eq!(round.len(), 1);
        assert!(
            pollster::block_on(scan.next_round(sst, obj))
                .unwrap()
                .is_none()
        );
    });
}

#[test]
fn a_block_of_another_size_than_its_index_entry_says_is_refused() {
    let spec = ScanSpec::new(KeyRange::all(), 1);
    with_one_row(|sst, obj| {
        let mut scan = pollster::block_on(Scan::plan(sst, obj, &spec)).unwrap();
        // A block that is not the size its index entry says is refused, and stays refused.
        scan.dbs[0].more[0].0 += 1;
        for _ in 0..2 {
            let r = pollster::block_on(scan.next_round(sst, obj));
            assert!(matches!(r, Err(Error::Corrupt("block size"))));
        }
    });
}

#[test]
fn plan_skips_only_what_mvcc_allows() {
    let pred = ZonePred {
        col: 1,
        test: ZoneTest::Range(Bound::Included(b"m".to_vec()), Bound::Unbounded),
    };
    let blocks = [
        block(5, 0, b"a", b"c"),
        block(5, 1, b"a", b"c"),
        block(50, 0, b"x", b"z"),
        block(5, 0, b"n", b"p"),
    ];
    let mut spec = ScanSpec::new(KeyRange::all(), 10);
    spec.preds = vec![pred];
    let mut out = Vec::new();
    index::encode_partition(&blocks, &mut out);
    let view = PartitionView::open(&out).unwrap();
    let planned = |spec: &ScanSpec| {
        let all = (0..4).map(|i| action(spec, &view.block(i, 0, u64::MAX).unwrap()).unwrap());
        all.collect::<Vec<_>>()
    };
    let (keys, read) = (Some(Action::KeysOnly), Some(Action::Read));
    assert_eq!(planned(&spec), [keys, keys, None, read]);
    spec.no_older_overlap = true;
    assert_eq!(planned(&spec), [None, keys, None, read]);
    // Without a predicate only the snapshot rules a block out.
    spec.preds.clear();
    assert_eq!(planned(&spec), [read, read, None, read]);
}
