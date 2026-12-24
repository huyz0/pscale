//! The set as bytes, and how many it may take.

use super::*;

/// A segment that takes as many bytes as one can.
fn largest(n: u64) -> Segment {
    Segment {
        at: Placed {
            pack: PackRef::new(u64::MAX, u128::from(n) << 60, 1, 1),
            key_version: u32::MAX,
            region: Region {
                offset: MAX_PACK - 1,
                len: MAX_PACK,
                table: u32::MAX,
                paged: MAX_PACK,
            },
        },
        heap: u64::MAX,
    }
}

/// However many indexes seal, and however large their numbers, what a fold makes of the set can
/// be written.
#[test]
fn a_fold_is_never_too_large_to_write() {
    let top = u64::MAX - 100;
    let mut set = IndexSet::new(u64::MAX, top);
    let count = 3_000;
    for n in 0..count {
        let build = set.create((top, top - n), b"about", top, top).unwrap();
        set.complete((top, top - n), build, vec![]).unwrap();
    }
    let keys: Vec<_> = set.indexes().keys().copied().collect();
    let mut full = 0;
    for round in 1..=3 {
        let position = top + round;
        let of = keys.iter().enumerate().map(|(i, &key)| {
            let index = set.get(key).unwrap();
            let at = round * 1_000_000 + i as u64 * 20;
            let seal = Seal {
                build: index.build,
                segments: (at..at + 20).map(largest).collect(),
                ..seal(index.reached, position, &[])
            };
            (key, seal)
        });
        let of = of.collect();
        let left = set.fold(position, of).unwrap();
        full += left.iter().filter(|r| r.why == Why::Full).count();
        let bytes = set.encode(&mac()).unwrap();
        assert!(IndexSet::decode(u64::MAX, &bytes, &mac()).unwrap() == set);
        let len = bytes.len();
        assert!(
            len <= set.weight() && set.weight() <= MAX_BYTES / 2,
            "{len}"
        );
        // The estimate is not so far off that it wastes the room.
        assert!(len * 10 >= set.weight() * 9, "{len} of {}", set.weight());
    }
    assert!(full > 1_000, "{full}");

    // One left out for want of room catches up only with nothing to add.
    let last = *keys
        .iter()
        .rev()
        .find(|k| set.get(**k).unwrap().behind)
        .unwrap();
    let from = set.get(last).unwrap().reached;
    let many = Vec::from_iter(0..20);
    refused(&mut set, |s| catch_up(s, last, seal(from, top + 3, &many)));
    catch_up(&mut set, last, seal(from, top + 3, &[])).unwrap();

    // Bounds have room beyond that, and an end.
    let bound = |len| {
        let key = vec![7; len];
        Some(Bound::seal(&key, Role::SearchStart, &TestKeys::new()).unwrap())
    };
    let all = |len| keys.iter().map(|k| (*k, (bound(len), None))).collect();
    let right = set.split(8, all(900)).unwrap();
    assert!(right.weight() > MAX_BYTES / 2);
    assert!(right.encode(&mac()).unwrap().len() <= right.weight());
    assert!(matches!(set.split(8, all(2_000)), Err(Error::TooLarge(_))));
}

/// What becomes of one index of a made-up set.
#[derive(Clone, Debug)]
struct Fate {
    about: Vec<u8>,
    built_from: u64,
    segments: Vec<u64>,
    complete: bool,
    behind: bool,
    invalid: bool,
    bounds: [Option<Vec<u8>>; 2],
}

fn fate() -> impl Strategy<Value = Fate> {
    let bound = || prop::option::of(prop::collection::vec(any::<u8>(), 0..40));
    let segments = prop::collection::vec(0..1_000u64, 0..12);
    (
        (prop::collection::vec(any::<u8>(), 0..60), any::<u64>()),
        segments,
        any::<(bool, bool, bool)>(),
        [bound(), bound()],
    )
        .prop_map(
            |((about, built_from), segments, (complete, behind, invalid), bounds)| Fate {
                about,
                built_from,
                segments,
                complete,
                behind,
                invalid,
                bounds,
            },
        )
}

fn set() -> impl Strategy<Value = IndexSet> {
    let key = (any::<u64>(), 0..9u64);
    let indexes = prop::collection::btree_map(key, fate(), 0..8);
    (any::<u64>(), 0..u64::MAX, indexes).prop_map(|(bucket, position, fates)| {
        let mut set = IndexSet::new(7, position);
        let mut of = BTreeMap::new();
        let mut bounds = BTreeMap::new();
        let keys = TestKeys::new();
        for (key, f) in &fates {
            let build = set.create(*key, &f.about, f.built_from, position).unwrap();
            if f.complete {
                set.complete(*key, build, vec![segment(5)]).unwrap();
            }
            if f.invalid {
                set.invalidate(*key).unwrap();
            }
            if !f.behind {
                of.insert(
                    *key,
                    Seal {
                        build,
                        ..seal(position, position + 1, &f.segments)
                    },
                );
            }
            let bound = |i: usize, role| {
                f.bounds[i]
                    .as_ref()
                    .map(|k| Bound::seal(k, role, &keys).unwrap())
            };
            let both = (bound(0, Role::SearchStart), bound(1, Role::SearchEnd));
            bounds.insert(*key, both);
        }
        set.fold(position + 1, of).unwrap();
        set.split(bucket, bounds).unwrap()
    })
}

proptest! {
    #[test]
    fn a_set_reads_back(set in set(), at in any::<prop::sample::Index>(), by in 1..=255u8) {
        let bytes = set.encode(&mac()).unwrap();
        prop_assert!(bytes.len() <= set.weight());
        prop_assert_eq!(&IndexSet::decode(set.bucket(), &bytes, &mac()).unwrap(), &set);
        let at = at.index(bytes.len());
        let mut changed = bytes.clone();
        changed[at] ^= by;
        for bad in [&changed, &bytes[..at]] {
            prop_assert!(IndexSet::decode(set.bucket(), bad, &mac()).is_err());
        }
        let other = MacKey::from_slice(&[4; 32]);
        prop_assert!(matches!(IndexSet::decode(set.bucket(), &bytes, &other), Err(Error::Checksum)));
        prop_assert!(IndexSet::decode(set.bucket() ^ 1, &bytes, &mac()).is_err());
    }

    /// Bytes signed with the right key, but not a set: an error or a set that encodes.
    #[test]
    fn a_signed_body_is_not_trusted(set in set(), at in any::<prop::sample::Index>(), by in 1..=255u8) {
        let mut body = set.encode(&mac()).unwrap();
        body.truncate(body.len() - 32);
        let at = at.index(body.len());
        body[at] ^= by;
        let tag = mac().sign(&body);
        body.extend_from_slice(&tag);
        if let Ok(read) = IndexSet::decode(set.bucket(), &body, &mac()) {
            let again = read.encode(&mac()).unwrap();
            prop_assert_eq!(IndexSet::decode(set.bucket(), &again, &mac()).unwrap(), read);
        }
    }
}

/// An index in a body made by hand.
#[derive(Clone, Copy)]
struct Raw {
    id: u64,
    build: u64,
    reached: u64,
    flags: u8,
    segments: usize,
}

/// A signed set at position 20 with 5 builds and `packs` packs, all in the first.
fn by_hand(packs: &[u8], indexes: &[Raw]) -> Vec<u8> {
    let mut out = b"PSIX\x05".to_vec();
    let put = |out: &mut Vec<u8>, of: &[u64]| of.iter().for_each(|v| put_varint(out, *v));
    put(&mut out, &[7, 20, 0, 0, 5, packs.len() as u64]);
    for p in packs {
        out.push(7);
        out.extend_from_slice(&[*p; 16]);
    }
    put(&mut out, &[indexes.len() as u64]);
    for i in indexes {
        put(&mut out, &[1, i.id, i.build, 5, 5, i.reached, 0]);
        out.push(i.flags);
        put(&mut out, &[i.segments as u64]);
        for _ in 0..i.segments {
            put(&mut out, &[0, 1, 0, 100, 10, 0, 3]);
        }
        if i.flags & 3 == 0 {
            put(&mut out, &[0]);
        }
    }
    let tag = mac().sign(&out);
    out.extend_from_slice(&tag);
    out
}

/// What no edit makes is refused, also when it is signed.
#[test]
fn a_set_no_edit_makes_is_refused() {
    let good = Raw {
        id: 1,
        build: 1,
        reached: 20,
        flags: 1,
        segments: 1,
    };
    let two = Raw {
        id: 2,
        build: 2,
        segments: 0,
        ..good
    };
    let decode = |packs: &[u8], of: &[Raw]| IndexSet::decode(7, &by_hand(packs, of), &mac());
    let lags = Raw {
        reached: 10,
        flags: 1 | 4,
        ..good
    };
    let invalid = Raw {
        reached: 10,
        flags: 2,
        segments: 0,
        ..good
    };
    for ok in [good, lags, Raw { flags: 0, ..good }] {
        assert_eq!(decode(&[1], &[ok, two]).unwrap().indexes().len(), 2);
    }
    assert!(decode(&[], &[invalid, two]).is_ok());
    for (why, packs, of) in [
        (
            "lags and does not say so",
            &[1][..],
            &[Raw { flags: 1, ..lags }][..],
        ),
        (
            "says it lags",
            &[1],
            &[Raw {
                flags: 1 | 4,
                ..good
            }],
        ),
        (
            "invalid and behind",
            &[],
            &[Raw {
                flags: 2 | 4,
                ..invalid
            }],
        ),
        ("invalid with segments", &[1], &[Raw { flags: 2, ..good }]),
        (
            "past the last fold",
            &[1],
            &[Raw {
                reached: 21,
                flags: 1 | 4,
                ..good
            }],
        ),
        ("a build not begun", &[1], &[Raw { build: 6, ..good }]),
        ("the same build", &[1], &[good, Raw { build: 1, ..two }]),
        ("out of order", &[1], &[two, good]),
        ("twice", &[1], &[good, Raw { id: 1, ..two }]),
        ("no such state", &[1], &[Raw { flags: 3, ..good }]),
        (
            "no such flag",
            &[1],
            &[Raw {
                flags: 1 | 32,
                ..good
            }],
        ),
        ("a pack of no segment", &[1, 2], &[good]),
        ("packs out of order", &[2, 1], &[good]),
        ("a pack twice", &[1, 1], &[good]),
        ("no such pack", &[], &[good]),
        (
            "too many segments",
            &[1],
            &[Raw {
                segments: MAX_SEGMENTS + 1,
                ..good
            }],
        ),
    ] {
        let got = decode(packs, of);
        assert!(matches!(got, Err(Error::Corrupt(_))), "{why}: {got:?}");
    }
}

/// Bytes written once stay readable: a change here is a change of the format.
#[test]
fn the_bytes_stay_as_they_are() {
    let mut set = ready(&[A, C]);
    let end = Bound::seal(b"\0\0\0\0\0\0\0\x02tab", Role::SearchEnd, &TestKeys::new()).unwrap();
    fold(&mut set, 300, [(A, seal(10, 300, &[1, 6]))]);
    let bounds = BTreeMap::from([(A, (None, None)), (C, (None, Some(end)))]);
    let mut set = set.split(8, bounds).unwrap();
    let build = set.create(B, b"2", 299, 300).unwrap();
    set.build(B, build, segment(9)).unwrap();
    let hex: String = set
        .encode(&mac())
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(hex, include_str!("../golden/set.hex").trim());
}

#[test]
fn a_thousand_indexes_of_ten_segments_take_a_megabyte_at_most() {
    let mut set = IndexSet::new(u64::MAX, 1 << 60);
    for i in 0..1_000 {
        let key = (1 << 40, i);
        let build = set.create(key, b"9", 1 << 60, 1 << 60).unwrap();
        let segments = (0..10).map(|s| Segment {
            at: Placed {
                // A pack of its own, as after merges.
                pack: PackRef::new(u64::MAX, u128::from(i), s, 0),
                key_version: 40,
                region: Region {
                    offset: 1 << 32,
                    len: 1 << 30,
                    table: 700,
                    paged: 1 << 30,
                },
            },
            heap: 1 << 24,
        });
        set.complete(key, build, segments.collect()).unwrap();
    }
    let len = set.encode(&mac()).unwrap().len();
    assert!(len <= 1 << 20, "{len}");
}

/// What a bound adds to the estimate is what it adds to the bytes, and little more.
#[test]
fn a_bounds_weight_is_close() {
    let set = ready(&[A]);
    let bound = |len, role| {
        let key = vec![7; len];
        Some(Bound::seal(&key, role, &TestKeys::new()).unwrap())
    };
    let sizes = |bounds| {
        let part = set.split(8, BTreeMap::from([(A, bounds)])).unwrap();
        (part.encode(&mac()).unwrap().len(), part.weight())
    };
    let (bytes, weight) = sizes((None, None));
    for len in [1, 16, 17, 900] {
        let (b, w) = sizes((bound(len, Role::SearchStart), bound(len, Role::SearchEnd)));
        let (b, w) = (b - bytes, w - weight);
        assert!(b <= w && w <= b + 32, "{len}: {b} bytes, {w} estimated");
    }
}

/// Indexes and segments get all of half the set's room, and not a byte more.
#[test]
fn the_room_is_used_to_the_end() {
    let room = MAX_BYTES / 2;
    let grown = |edit: &dyn Fn(&mut IndexSet)| {
        let mut set = ready(&[A]);
        let before = set.weight();
        edit(&mut set);
        set.weight() - before
    };
    let index = grown(&|set| assert!(set.create(B, b"", 10, 10).is_ok()));
    let segment = grown(&|set| fold(set, 20, [(A, seal(10, 20, &[1]))]));

    // A bound of the length that makes what is left a whole number of segments and indexes.
    let step = index - segment;
    assert!(index.is_multiple_of(step) && segment.is_multiple_of(step));
    let bounded = |len| {
        let key = vec![7; len];
        let bound = Bound::seal(&key, Role::SearchStart, &TestKeys::new()).unwrap();
        ready(&[A])
            .split(7, BTreeMap::from([(A, (Some(bound), None))]))
            .unwrap()
    };
    let set = (1..=step)
        .map(bounded)
        .find(|s| (room - s.weight()).is_multiple_of(step));
    let set = set.unwrap();
    let fill = |set: &mut IndexSet, left: usize| {
        // So many segments that they take the room of some indexes.
        let whole = |n: &usize| (n * segment).is_multiple_of(index);
        let many = (1..=MAX_SEGMENTS).rev().find(whole).unwrap();
        let much = index + many * segment;
        for key in 0.. {
            let spare = room - set.weight() - left;
            if spare == 0 {
                break;
            }
            let build = set.create((9, key), b"", 10, 10).unwrap();
            if spare >= much {
                let segments = (0..many as u64).map(self::segment).collect();
                set.complete((9, key), build, segments).unwrap();
            }
        }
    };

    // Segments up to the last byte, but none past it.
    let count = (1..=8).find(|n| (room - set.weight() - n * segment).is_multiple_of(index));
    let count = count.unwrap() as u64;
    let mut full = set.clone();
    fill(&mut full, count as usize * segment);
    let numbers: Vec<u64> = (0..=count).collect();
    let mut over = full.clone();
    let of = seals(&over, [(A, seal(10, 20, &numbers))]);
    let left = over.fold(20, of).unwrap();
    assert_eq!(left[0].why, Why::Full);
    fold(&mut full, 20, [(A, seal(10, 20, &numbers[1..]))]);
    assert_eq!(full.weight(), room);

    // The same for an index.
    let mut full = set;
    fold(&mut full, 20, [(A, seal(10, 20, &numbers[1..]))]);
    fill(&mut full, index);
    full.create(B, b"", 20, 20).unwrap();
    assert_eq!(full.weight(), room);
    refused(&mut full, |s| s.create(C, b"", 20, 20).map(|_| ()));
}
