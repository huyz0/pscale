//! The manifest's SST set (AC-30).

mod common;

use common::*;
use proptest::prelude::*;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{HeatHint, MAX_HEAT_HINTS, SstEntry, SstSet};
use pscale_sst::read::MemObject;
use pscale_sst::reader::Lookup;
use pscale_sst::{Error, KeyRange, Kind, RangeTombstone, Sst, SstMeta, WriterOptions};

fn key_range() -> impl Strategy<Value = KeyRange> {
    (
        proptest::collection::vec(0u8..4, 0..3),
        proptest::option::of(proptest::collection::vec(0u8..4, 0..3)),
    )
        .prop_map(|(start, end)| KeyRange { start, end })
}

fn sst(rows: &[Row], tombs: &[RangeTombstone]) -> SstMeta {
    build(rows, tombs, small_opts(Codec::None)).0
}

/// Every key of length at most 3 over the test alphabet, plus the empty key.
fn universe() -> Vec<Vec<u8>> {
    let mut out = vec![vec![]];
    for len in 1..=3 {
        let mut cur = vec![vec![]];
        for _ in 0..len {
            cur = cur
                .into_iter()
                .flat_map(|p: Vec<u8>| (0u8..5).map(move |b| [p.clone(), vec![b]].concat()))
                .collect();
        }
        out.extend(cur);
    }
    out
}

proptest! {
    #![proptest_config(config(64))]

    /// AC-30: a set round-trips through its encoding, and `has_older_overlap` equals a brute
    /// force over a finite key universe: some key inside the range and both clips lies within
    /// an older SST's key bounds or under one of its tombstones. It is also sound: an older SST
    /// that really holds such a key is always reported.
    #[test]
    fn sets_round_trip_and_overlap_matches_brute_force(
        specs in proptest::collection::vec((rows_over(12, 4, 5, 4), tombs_over(2, 5), 0u8..3, key_range()), 1..5),
        range in key_range(),
        drop_ts in 1u64..40,
    ) {
        let mut set = SstSet::default();
        for (i, (rows, tombs, level, clip)) in specs.iter().enumerate() {
            set.ssts.push(SstEntry { id: i as u128 * 7, level: *level, seq: i as u64, clip: clip.clone(), meta: sst(rows, tombs) });
        }
        set.drops.push(RangeTombstone { start: vec![1], end: vec![2], ts: drop_ts });
        set.heat.push(HeatHint { range: range.clone(), weight: 3 });
        let enc = set.encode().unwrap();
        prop_assert_eq!(SstSet::decode(&enc).unwrap(), set.clone());
        let keys = universe();
        for i in 0..set.ssts.len() {
            let me = &set.ssts[i];
            let older = |held: &dyn Fn(usize, &SstEntry, &Vec<u8>) -> bool| {
                set.ssts.iter().enumerate().any(|(j, o)| {
                    j != i && o.older_than(me) && keys.iter().any(|k| {
                        held(j, o, k) && range.contains(k) && me.clip.contains(k) && o.clip.contains(k)
                    })
                })
            };
            let covered = |o: &SstEntry, k: &Vec<u8>| o.meta.tombstones.iter().any(|t| t.covers(k));
            let in_bounds = older(&|_, o, k| {
                (o.meta.has_entries() && o.meta.min_key <= *k && *k <= o.meta.max_key) || covered(o, k)
            });
            let really = older(&|j, o, k| specs[j].0.iter().any(|r| &r.0 == k) || covered(o, k));
            let got = set.has_older_overlap(i, &range);
            prop_assert_eq!(got, in_bounds, "sst {}", i);
            prop_assert!(got || !really, "sst {} misses a real older key", i);
        }
    }
}

/// AC-30: older-than follows levels and L0 order.
#[test]
fn levels_and_l0_order_decide_age() {
    let m = sst(&[(b"a".to_vec(), 1, Kind::Put, vec![])], &[]);
    let e = |level, seq| SstEntry {
        id: 0,
        level,
        seq,
        clip: KeyRange::all(),
        meta: m.clone(),
    };
    assert!(e(0, 1).older_than(&e(0, 2)) && !e(0, 2).older_than(&e(0, 1)));
    assert!(e(1, 9).older_than(&e(0, 1)) && e(2, 0).older_than(&e(1, 0)));
    assert!(
        !e(1, 0).older_than(&e(1, 1)),
        "one level below L0 holds no older data for itself"
    );
}

/// AC-30: the set refuses over 64 heat hints and over 2 MiB, and refuses damaged bytes.
#[test]
fn sets_refuse_what_exceeds_their_bounds() {
    let mut set = SstSet {
        heat: (0..=MAX_HEAT_HINTS as u32)
            .map(|w| HeatHint {
                range: KeyRange::all(),
                weight: w,
            })
            .collect(),
        ..SstSet::default()
    };
    assert!(matches!(set.encode(), Err(Error::TooLarge(_))));
    set.heat.truncate(MAX_HEAT_HINTS);
    let enc = set.encode().unwrap();
    assert!(SstSet::decode(&enc).is_ok());
    for i in 0..enc.len() {
        let mut bad = enc.clone();
        bad[i] ^= 1;
        assert!(SstSet::decode(&bad).is_err(), "flip at {i}");
    }
    // A wide top index, repeated, passes 2 MiB.
    let rows: Vec<Row> = (0..2_000u32)
        .map(|i| (format!("{i:06}").into_bytes(), 1, Kind::Put, vec![]))
        .collect();
    let opts = WriterOptions {
        block_size: 64,
        index_partition: 64,
        filter_keys: 4,
        ..WriterOptions::default()
    };
    let (wide, _) = build(&rows, &[], opts);
    let big = SstSet {
        ssts: (0..120)
            .map(|i| SstEntry {
                id: i,
                level: 1,
                seq: 0,
                clip: KeyRange::all(),
                meta: wide.clone(),
            })
            .collect(),
        ..SstSet::default()
    };
    assert!(matches!(big.encode(), Err(Error::TooLarge(_))));
    assert!(SstSet::decode(&vec![0u8; 3 * 1024 * 1024]).is_err());
}

/// AC-30: a clip hides keys outside it, and a drop hides older versions under it.
#[test]
fn clips_and_drops_hide_keys() {
    let rows: Vec<Row> = vec![
        (b"a".to_vec(), 5, Kind::Put, b"1".to_vec()),
        (b"m".to_vec(), 5, Kind::Put, b"2".to_vec()),
    ];
    let (m, bytes) = build(&rows, &[], WriterOptions::default());
    let obj = MemObject(bytes);
    let clipped = Sst {
        meta: &m,
        clip: KeyRange::new(b"a", b"b"),
    };
    assert!(matches!(
        pollster::block_on(clipped.get(&obj, b"a", 9)).unwrap(),
        Lookup::Found { .. }
    ));
    assert_eq!(
        pollster::block_on(clipped.get(&obj, b"m", 9)).unwrap(),
        Lookup::Absent
    );
    let set = SstSet {
        drops: vec![RangeTombstone {
            start: b"m".to_vec(),
            end: b"n".to_vec(),
            ts: 6,
        }],
        ..SstSet::default()
    };
    assert!(set.dropped(b"m", 5) && !set.dropped(b"m", 6) && !set.dropped(b"a", 5));
}
