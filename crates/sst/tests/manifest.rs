//! The manifest's SST set (AC-30, AC-38).

mod common;

use common::*;
use proptest::prelude::*;
use pscale_sst::codec::Codec;
use pscale_sst::manifest::{MAX_HEAT_HINTS, SealedRange, SstEntry, SstSet, sorted_files};
use pscale_sst::reader::Lookup;
use pscale_sst::{Error, KeyRange, Kind, RangeTombstone, Sst, SstMeta, WriterOptions};

/// A bound over the test alphabet in one of two databases, or the empty key.
fn bound() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(0u8..4, 0..3).prop_map(
        |raw| {
            if raw.is_empty() { raw } else { in_db(&raw) }
        },
    )
}

fn key_range() -> impl Strategy<Value = KeyRange> {
    (bound(), proptest::option::of(bound())).prop_map(|(start, end)| KeyRange { start, end })
}

fn sst(rows: &[Row], tombs: &[RangeTombstone]) -> SstMeta {
    build(rows, tombs, small_opts(Codec::None)).0
}

/// Every key of both databases whose rest has at most 3 bytes over the test alphabet, plus the
/// empty key.
fn universe() -> Vec<Vec<u8>> {
    let mut rests = vec![vec![]];
    for len in 1..=3 {
        let mut cur = vec![vec![]];
        for _ in 0..len {
            cur = cur
                .into_iter()
                .flat_map(|p: Vec<u8>| (0u8..5).map(move |b| [p.clone(), vec![b]].concat()))
                .collect();
        }
        rests.extend(cur);
    }
    let mut out = vec![vec![]];
    for db in [DB, DB + 1] {
        out.extend(rests.iter().map(|r| key(db, r)));
    }
    out
}

fn entry(level: u8, seq: u64, clip: &KeyRange, meta: SstMeta) -> SstEntry {
    SstEntry::new(level, seq, clip, meta, keys()).unwrap()
}

proptest! {
    #![proptest_config(config(64))]

    /// AC-30: a set round-trips through its encoding, and `has_older_overlap` equals a brute
    /// force over a finite key universe: the SST is newer than the folded commits, or some key
    /// inside the range and both clips lies in a database another SST holds whose oldest version
    /// is older than this one's newest (by timestamp, whatever the seq). It is also sound,
    /// checked without that rule: an SST that really holds a version of one of this one's keys
    /// older than this one's version, or an unfolded commit that could, is always reported.
    #[test]
    fn sets_round_trip_and_overlap_matches_brute_force(
        specs in proptest::collection::vec((rows_over(12, 4, 5, 4), tombs_over(2, 5), 0u8..3, key_range()), 1..5),
        range in key_range(),
        drop_ts in 1u64..40,
        folded in 0u64..45,
    ) {
        let mut set = SstSet::default();
        for (i, (rows, tombs, level, clip)) in specs.iter().enumerate() {
            set.ssts.push(entry(*level, i as u64, clip, sst(rows, tombs)));
        }
        set.add_drop(&KeyRange::new(&key(DB, &[1]), &key(DB, &[2])), drop_ts, keys()).unwrap();
        set.add_heat(&range, 3, keys()).unwrap();
        let enc = set.encode().unwrap();
        prop_assert_eq!(SstSet::decode(&enc, keys()).unwrap(), set.clone());
        let universe = universe();
        for i in 0..set.ssts.len() {
            let me = &set.ssts[i];
            let clip = |e: &SstEntry, k: &[u8]| e.clip.bounds().contains(k);
            let seen = |k: &[u8]| range.contains(k) && clip(me, k);
            let in_dbs = set.ssts.iter().enumerate().any(|(j, o)| {
                j != i && o.meta.min_ts < me.meta.max_ts && universe.iter().any(|k| {
                    seen(k) && clip(o, k)
                        && pscale_sst::bound::db_of(k).is_some_and(|d| o.meta.row(d).is_some())
                })
            });
            let got = set.has_older_overlap(i, &range, folded);
            prop_assert_eq!(got, me.meta.max_ts > folded || in_dbs, "sst {}", i);
            // Soundness from the rows themselves: a version of a key `me` holds, older than
            // `me`'s, in another SST; or room for an unfolded commit below one of `me`'s.
            let older_row = specs[i].0.iter().any(|(k, t, ..)| {
                seen(k) && specs.iter().enumerate().any(|(j, (rows, ..))| {
                    j != i && clip(&set.ssts[j], k) && rows.iter().any(|r| &r.0 == k && r.1 < *t)
                })
            });
            let unfolded_room = specs[i].0.iter().any(|(_, t, ..)| *t > folded.saturating_add(1));
            prop_assert!(got || !(older_row || unfolded_room), "sst {} misses an older version", i);
        }
    }
}

/// AC-30: the set refuses over 64 heat hints and over 2 MiB, and refuses damaged bytes.
#[test]
fn sets_refuse_what_exceeds_their_bounds() {
    let mut set = SstSet::default();
    for w in 0..=MAX_HEAT_HINTS as u32 {
        set.add_heat(&KeyRange::all(), w, keys()).unwrap();
    }
    assert!(matches!(set.encode(), Err(Error::TooLarge(_))));
    set.heat.truncate(MAX_HEAT_HINTS);
    let enc = set.encode().unwrap();
    assert!(SstSet::decode(&enc, keys()).is_ok());
    for i in 0..enc.len() {
        let mut bad = enc.clone();
        bad[i] ^= 1;
        assert!(SstSet::decode(&bad, keys()).is_err(), "flip at {i}");
    }
    // A wide directory (600 databases), repeated, passes 2 MiB.
    let rows: Vec<Row> = (0..600u64)
        .map(|db| (key(db, b"k"), 1, Kind::Put, vec![]))
        .collect();
    let (wide, _) = build(&rows, &[], WriterOptions::default());
    let big = SstSet {
        ssts: (0..120)
            .map(|_| entry(1, 0, &KeyRange::all(), wide.clone()))
            .collect(),
        ..SstSet::default()
    };
    assert!(matches!(big.encode(), Err(Error::TooLarge(_))));
    assert!(SstSet::decode(&vec![0u8; 3 * 1024 * 1024], keys()).is_err());
}

/// AC-30: a clip hides keys outside it, and a drop hides older versions under it.
#[test]
fn clips_and_drops_hide_keys() {
    let rows: Vec<Row> = vec![
        (key(DB, b"a"), 5, Kind::Put, b"1".to_vec()),
        (key(DB, b"m"), 5, Kind::Put, b"2".to_vec()),
    ];
    let (m, bytes) = build(&rows, &[], WriterOptions::default());
    let obj = mem(&bytes);
    let clipped = Sst {
        meta: &m,
        clip: KeyRange::new(&key(DB, b"a"), &key(DB, b"b")),
        keys: keys(),
    };
    assert!(matches!(
        pollster::block_on(clipped.get(&obj, &key(DB, b"a"), 9)).unwrap(),
        Lookup::Found { .. }
    ));
    assert_eq!(
        pollster::block_on(clipped.get(&obj, &key(DB, b"m"), 9)).unwrap(),
        Lookup::Absent
    );
    let mut set = SstSet::default();
    set.add_drop(&KeyRange::new(&key(DB, b"m"), &key(DB, b"n")), 6, keys())
        .unwrap();
    let (m5, m6, a5) = (key(DB, b"m"), key(DB, b"m"), key(DB, b"a"));
    assert!(set.dropped(&m5, 5) && !set.dropped(&m6, 6) && !set.dropped(&a5, 5));
}

/// A key of `db` past the 16 clear bytes: a bound of it is sealed.
fn long(db: u64, rest: &str) -> Vec<u8> {
    key(db, format!("table/0001/{rest}").as_bytes())
}

/// AC-38: key-granular ranges are sealed past their ids and round-trip; with one database's key
/// revoked its ranges stay opaque, the rest decode, and nothing of the sealed rest shows in
/// the encoding; a key-granular range across two databases is refused.
#[test]
fn key_granular_ranges_are_sealed_and_opaque_when_revoked() {
    let ring = TestKeys::new();
    let rows: Vec<Row> = [DB, DB + 1]
        .iter()
        .map(|&db| (long(db, "row-k"), 5, Kind::Put, b"v".to_vec()))
        .collect();
    let (m, _) = build_with(&ring, 9, &rows, &[], WriterOptions::default());
    let clip_a = KeyRange::new(
        &long(DB, "aaaa-secret-left"),
        &long(DB, "zzzz-secret-right"),
    );
    let clip_b = KeyRange::new(&long(DB + 1, "a"), &long(DB + 1, "z"));
    let mut set = SstSet {
        ssts: vec![
            SstEntry::new(1, 0, &clip_a, m.clone(), &ring).unwrap(),
            SstEntry::new(1, 0, &clip_b, m.clone(), &ring).unwrap(),
        ],
        ..SstSet::default()
    };
    set.add_drop(&KeyRange::new(&long(DB, "d0"), &long(DB, "d9")), 7, &ring)
        .unwrap();
    set.add_heat(&clip_b, 2, &ring).unwrap();
    let enc = set.encode().unwrap();
    for planted in [&b"secret-left"[..], b"secret-right"] {
        assert!(
            !enc.windows(planted.len()).any(|w| w == planted),
            "a sealed bound leaks"
        );
    }
    assert_eq!(SstSet::decode(&enc, &ring).unwrap(), set);
    assert_eq!(set.ssts[0].clip.plain.as_ref(), Some(&clip_a));

    ring.revoke(DB);
    let opaque = SstSet::decode(&enc, &ring).unwrap();
    assert_eq!(opaque.ssts[0].clip.plain, None);
    assert_eq!(opaque.ssts[1].clip.plain.as_ref(), Some(&clip_b));
    assert_eq!(opaque.heat[0].range.plain.as_ref(), Some(&clip_b));
    assert_eq!(opaque.drops[0].range.plain, None);
    assert!(
        opaque.dropped(&long(DB, "d5"), 1),
        "an opaque drop fails closed"
    );
    assert!(!opaque.dropped(&long(DB + 1, "d5"), 1));
    // The opaque clip still bounds the entry by its ids.
    let ids = opaque.ssts[0].clip.bounds();
    assert!(ids.contains(&long(DB, "aaaa-secret-left")) && !ids.contains(&key(DB + 1, b"")));
    assert_eq!(
        opaque.encode().unwrap(),
        enc,
        "opaque bounds re-encode unchanged"
    );

    let across = KeyRange::new(&long(DB, "a"), &long(DB + 1, "a"));
    assert!(matches!(
        SstEntry::new(1, 0, &across, m.clone(), &ring),
        Err(Error::TooLarge(_))
    ));
    // Ending exactly at the next database's first key stays in one database.
    ring.grant(DB);
    let to_next = KeyRange::new(&long(DB, "a"), &(DB + 1).to_be_bytes());
    assert!(SstEntry::new(1, 0, &to_next, m, &ring).is_ok());
}

/// AC-30: a pinned entry of a revoked database keeps only its rows, under its id range, beside
/// the same SST's entry for the others; a whole-database drop needs no key.
#[test]
fn pinned_entries_and_whole_database_drops() {
    let ring = TestKeys::new();
    let rows: Vec<Row> = [DB, DB + 1, DB + 2]
        .iter()
        .map(|&db| (key(db, b"k"), 5, Kind::Put, b"v".to_vec()))
        .collect();
    let (m, _) = build_with(&ring, 3, &rows, &[], WriterOptions::default());
    let whole = SstEntry::new(1, 0, &KeyRange::all(), m, &ring).unwrap();
    let pinned = whole.pin(DB + 1).unwrap();
    assert_eq!(pinned.meta.dbs.len(), 1);
    assert_eq!(pinned.meta.dbs[0].db_id, DB + 1);
    assert!(whole.pin(DB + 9).is_none());
    let rest = SstEntry::new(
        1,
        0,
        &KeyRange::new(&key(DB + 2, b""), &key(DB + 3, b"")),
        whole.meta.clone(),
        &ring,
    )
    .unwrap();
    let mut set = SstSet {
        ssts: vec![pinned.clone(), rest],
        ..SstSet::default()
    };
    set.add_drop(&KeyRange::new(&key(DB, b""), &key(DB + 1, b"")), 9, &ring)
        .unwrap();
    ring.revoke(DB + 1);
    ring.revoke(DB);
    let enc = set.encode().unwrap();
    let back = SstSet::decode(&enc, &ring).unwrap();
    assert_eq!(
        back.ssts[0].clip.plain, pinned.clip.plain,
        "id-only clips need no key"
    );
    assert!(back.ssts[0].touches(&KeyRange::new(&key(DB + 1, b"a"), &key(DB + 1, b"b"))));
    assert!(!back.ssts[0].touches(&KeyRange::new(&key(DB + 2, b"a"), &key(DB + 2, b"b"))));
    assert!(back.drops_database(DB) && !back.drops_database(DB + 1));
    let mut sealed = SstSet::default();
    ring.grant(DB);
    sealed
        .add_drop(&KeyRange::new(&long(DB, "a"), &long(DB, "b")), 9, &ring)
        .unwrap();
    assert!(
        !sealed.drops_database(DB),
        "a key-granular drop is not a whole database"
    );
}

/// The unclipped range needs no key, and a set of another version or with trailing bytes is
/// refused.
#[test]
fn unclipped_ranges_and_foreign_sets() {
    let all = SealedRange::all();
    assert_eq!(all.bounds(), KeyRange::all());
    assert_eq!(all.by_ids(), KeyRange::all());
    let mut set = SstSet::default();
    set.add_heat(&KeyRange::all(), 1, keys()).unwrap();
    assert_eq!(set.heat[0].range, all);
    let enc = set.encode().unwrap();
    let payload = &pscale_sst::codec::open(&enc, 1 << 20).unwrap();
    let mut other = payload.bytes().to_vec();
    other[0] = 9;
    let mut env = Vec::new();
    pscale_sst::codec::seal(
        &mut env,
        &other,
        Codec::None,
        &mut pscale_sst::codec::Scratch::default(),
    );
    assert!(matches!(
        SstSet::decode(&env, keys()),
        Err(Error::Corrupt(_))
    ));
    let mut long = payload.bytes().to_vec();
    long.push(0);
    let mut env = Vec::new();
    pscale_sst::codec::seal(
        &mut env,
        &long,
        Codec::None,
        &mut pscale_sst::codec::Scratch::default(),
    );
    assert!(matches!(
        SstSet::decode(&env, keys()),
        Err(Error::Corrupt(_))
    ));
}

/// An entry whose id is not its directory's SST is refused: a set cannot point one SST's name at
/// another's directory.
#[test]
fn an_entry_naming_another_ssts_directory_is_refused() {
    let m = sst(&[(key(DB, b"a"), 1, Kind::Put, vec![])], &[]);
    let set = SstSet {
        ssts: vec![entry(1, 0, &KeyRange::all(), m)],
        ..SstSet::default()
    };
    assert_eq!(set.ssts[0].id, SST_ID);
    let enc = set.encode().unwrap();
    let mut p = pscale_sst::codec::open(&enc, 1 << 20)
        .unwrap()
        .bytes()
        .to_vec();
    p[2] ^= 1; // version, count, then the entry's id
    let mut env = Vec::new();
    pscale_sst::codec::seal(
        &mut env,
        &p,
        Codec::None,
        &mut pscale_sst::codec::Scratch::default(),
    );
    assert!(matches!(
        SstSet::decode(&env, keys()),
        Err(Error::Corrupt(_))
    ));
}

/// What an entry may hold: from its first database's keys to its last's, inside its clip.
#[test]
fn an_extent_is_the_hull_of_the_databases_inside_the_clip() {
    let rows =
        [(DB, b"b"), (DB + 1, b"c")].map(|(db, k)| (key(db, k), 1, Kind::Put, b"v".to_vec()));
    let (first, last) = (key(DB, b"b"), key(DB + 1, b"c"));
    let e = entry(0, 1, &KeyRange::all(), sst(&rows, &[]));
    let extent = e.extent();
    assert!(extent.contains(&first) && extent.contains(&last));
    assert!(!extent.contains(&key(DB - 1, b"b")) && !extent.contains(&key(DB + 2, b"")));
    let clip = KeyRange::new(&key(DB, b"a"), &key(DB + 1, b""));
    let clipped = entry(0, 1, &clip, sst(&rows, &[])).extent();
    assert!(clipped.contains(&first) && !clipped.contains(&last));
}

/// Level 0's files come first, oldest first, one for each fold; then the run's, whatever wrote
/// them.
#[test]
fn a_file_is_one_fold_s_outputs_or_the_run() {
    let at = |level, seq, k: &[u8]| {
        let clip = KeyRange::new(&key(DB, k), &key(DB, &[k, b"\xff"].concat()));
        let rows = [(key(DB, k), 1, Kind::Put, b"v".to_vec())];
        entry(level, seq, &clip, sst(&rows, &[]))
    };
    let all = [
        at(1, 1, b"a"),
        at(0, 5, b"a"),
        at(1, 2, b"b"),
        at(0, 4, b"b"),
        at(0, 5, b"b"),
    ];
    let files = sorted_files(&all.iter().collect::<Vec<_>>(), &KeyRange::all());
    assert_eq!(files, [vec![3], vec![1, 4], vec![0, 2]]);
}
