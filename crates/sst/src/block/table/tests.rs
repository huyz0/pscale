use super::super::{Block, BlockBuilder};
use super::*;
use crate::entry::EntryRef;
use proptest::prelude::*;

fn add(b: &mut BlockBuilder, key: &[u8], ts: u64, value: &[u8]) {
    let kind = Kind::Put;
    b.add(&EntryRef {
        key,
        ts,
        kind,
        value,
    });
}

/// The page of a block as it is stored.
fn page(stored: &[u8]) -> Vec<u8> {
    assert!(
        Block::parse(stored).unwrap().table.is_none(),
        "still to be made"
    );
    let mut page = stored.to_vec();
    page.resize(stored.len() + room(stored), 0xEE);
    fill(&mut page, stored.len()).unwrap();
    page
}

/// A block of `keys`, each at every one of `versions`, with values of `len` bytes.
fn block(keys: &[Vec<u8>], versions: &[u64], len: usize) -> Vec<u8> {
    let mut b = BlockBuilder::new();
    for (i, k) in keys.iter().enumerate() {
        for &ts in versions {
            add(&mut b, k, ts, &vec![(i as u64 ^ ts) as u8; len]);
        }
    }
    let size = b.size();
    let bytes = page(b.finish());
    assert_eq!(bytes.len(), size);
    bytes
}

/// The width of a block's heads, if it has a table, and how long their prefix is.
fn shape(bytes: &[u8]) -> Option<(usize, usize)> {
    let t = Block::open(bytes).unwrap().table?;
    Some((t.width, t.prefix.len()))
}

fn numbered(n: u32, step: u32) -> Vec<Vec<u8>> {
    let key = |i: u32| [&[7; 12][..], &(i * step).to_be_bytes()].concat();
    (0..n).map(key).collect()
}

/// Spread as a hash spreads them, sorted.
fn random(n: u64) -> Vec<Vec<u8>> {
    let word = |i: u64| crate::ribbon::key_hash(&i.to_le_bytes()).to_be_bytes();
    let key = |i| [&[7; 12][..], &word(i), &word(!i)].concat();
    let mut keys: Vec<Vec<u8>> = (0..n).map(key).collect();
    keys.sort();
    keys
}

#[test]
fn a_table_is_as_narrow_as_tells_keys_apart_and_never_large() {
    assert_eq!(shape(&block(&numbered(200, 2), &[5], 100)), Some((2, 14)));
    // Eight-byte values leave no room for one.
    assert_eq!(shape(&block(&numbered(200, 2), &[5], 8)), None);
    // Two bytes of three tell neighbours apart that lie far enough from each other.
    assert_eq!(
        shape(&block(&numbered(200, 1_000), &[5], 100)),
        Some((2, 13))
    );
    let pair = |i: u32| [&[7; 12][..], &(((i / 2) << 16) + i % 2).to_be_bytes()].concat();
    let pairs: Vec<Vec<u8>> = (0..200).map(pair).collect();
    assert_eq!(shape(&block(&pairs, &[5], 100)), Some((4, 13)));
    assert_eq!(shape(&block(&random(150), &[5], 180)), Some((2, 12)));
    // Keys that differ behind eight equal bytes are not told apart by any head.
    let late = |i: u32| [&(i % 2).to_be_bytes()[..], &[0; 8], &i.to_be_bytes()].concat();
    let mut keys: Vec<Vec<u8>> = (0..100).map(late).collect();
    keys.sort();
    assert_eq!(shape(&block(&keys, &[5], 200)), None);
    // A key's versions count for nothing: they are found from its first.
    assert_eq!(shape(&block(&random(5), &[9, 7, 5, 3], 200)), Some((2, 12)));
    // One key alone needs none; positions end at 64 KiB.
    assert_eq!(shape(&block(&numbered(1, 1), &[5], 5_000)), None);
    assert_eq!(shape(&block(&numbered(2, 1), &[5], 32_000)), Some((2, 15)));
    assert_eq!(shape(&block(&numbered(2, 1), &[5], 33_000)), None);
    // A longer prefix than a byte counts is cut.
    let long = |i: u8| [&[1; 300][..], &[i]].concat();
    assert_eq!(shape(&block(&[long(1), long(2)], &[5], 4_000)), None);
}

#[test]
fn a_block_keeps_to_its_limit_and_drops_the_table_that_passes_it() {
    let limit = 4_096;
    for len in [0, 1, 40, 60, 100, 187, 400, 1_000, 5_000] {
        let mut b = BlockBuilder::limited(limit);
        let (mut most, mut i) = (0, 0u32);
        let keys = numbered(20_000, 257);
        for _ in 0..20 {
            while b.fits(&EntryRef {
                key: &keys[i as usize],
                ts: 1,
                kind: Kind::Put,
                value: &vec![1; len],
            }) {
                add(&mut b, &keys[i as usize], 1, &vec![1; len]);
                i += 1;
                if len > limit {
                    break;
                }
            }
            let (n, size) = (b.len(), b.size());
            assert_eq!(page(b.finish()).len(), size);
            assert!(size <= limit || n == 1, "{size} bytes of {n}");
            most = most.max(size);
            b.reset();
        }
        assert!(
            most + len + 64 > limit,
            "blocks of {len} are filled: {most}"
        );
    }
    // Twelve entries whose table would pass the limit by a byte, and just fits.
    let keys = numbered(12, 1);
    let whole = block(&keys, &[1], 100).len();
    for (limit, table) in [(whole, true), (whole - 1, false)] {
        let mut b = BlockBuilder::limited(limit);
        keys.iter().for_each(|k| add(&mut b, k, 1, &[0; 100]));
        assert_eq!(shape(&page(b.finish())).is_some(), table);
    }
}

/// `key` at `ts` found with the table as it is without it.
fn same(bytes: &[u8], key: &[u8], ts: u64) -> bool {
    let with = Block::open(bytes).unwrap();
    let without = Block {
        table: None,
        ..with
    };
    let (a, b) = (with.find(key, ts).unwrap(), without.find(key, ts).unwrap());
    assert_eq!(a, b, "{key:?} at {ts}");
    let told = with
        .table
        .unwrap()
        .find(with.entries, None, key, ts)
        .unwrap();
    told.is_some()
}

#[test]
fn a_table_tells_every_key_of_common_shapes() {
    for keys in [numbered(200, 2), numbered(150, 700), random(150)] {
        let bytes = block(&keys, &[8], 180);
        for k in &keys {
            let mut near = [k.clone(), k.clone(), k[..k.len() - 1].to_vec(), k.clone()];
            *near[1].last_mut().unwrap() ^= 1;
            near[3].push(0);
            for k in near {
                assert!([7, 8, 9].iter().all(|&ts| same(&bytes, &k, ts)));
            }
        }
        for k in [&b""[..], b"\x07", &[7; 12], &[7; 30], &[6; 30], &[8; 2]] {
            assert!(same(&bytes, k, 8));
        }
    }
    // More versions than it steps over: the last ones are found without it.
    for keys in [numbered(20, 1), random(20)] {
        let bytes = block(&keys, &[90, 80, 70, 60, 50, 40], 180);
        for k in &keys {
            assert!([90, 85, 65, 60].iter().all(|&ts| same(&bytes, k, ts)));
            assert!([55, 45, 40, 30].iter().all(|&ts| !same(&bytes, k, ts)));
        }
    }
}

#[test]
fn a_damaged_table_is_refused_or_misses_and_never_panics() {
    let keys = numbered(40, 3);
    let good = block(&keys, &[5], 100);
    let entries = Block::open(&good).unwrap().entries().len();
    for i in entries..good.len() {
        for flip in [0x01, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[i] ^= flip;
            if let Ok(b) = Block::open(&bad) {
                keys.iter().for_each(|k| drop(b.find(k, 5)));
            }
        }
    }
    let end = good.len() - TRAILER;
    for (at, byte) in [(end + 6, 3), (end + 6, 0), (end + 5, 0xFF)] {
        let mut bad = good.clone();
        bad[at] = byte;
        assert!(Block::open(&bad).is_err(), "{at}");
    }
    // The first entry said to lie past the entries, and in the middle of another.
    let at = end - 14 - 40 * (2 + 2);
    let mut bad = good.clone();
    bad[at..at + 2].copy_from_slice(&[0xFF; 2]);
    assert!(Block::open(&bad).unwrap().find(&keys[0], 5).is_err());
}

fn stems() -> impl Strategy<Value = Vec<Vec<u8>>> {
    // Few byte values, zero among them, so that keys are prefixes and neighbours of others.
    let byte = prop_oneof![Just(0u8), Just(1), Just(0xFF)];
    prop::collection::btree_set(prop::collection::vec(byte, 0..14), 2..60)
        .prop_map(|s| s.into_iter().collect())
}

proptest! {
    #[test]
    fn a_table_changes_no_answer(
        prefix in prop::collection::vec(any::<u8>(), 0..5),
        stems in stems(),
        asked in stems(),
        versions in 1usize..7,
    ) {
        let whole = |s: &Vec<u8>| [&prefix[..], s].concat();
        let keys: Vec<Vec<u8>> = stems.iter().map(whole).collect();
        let versions = &[60, 50, 40, 30, 20, 10][..versions.min(6)];
        let bytes = block(&keys, versions, 1_000 / versions.len());
        prop_assume!(shape(&bytes).is_some());
        for k in keys.iter().chain(&asked).cloned().chain(asked.iter().map(whole)) {
            for ts in [5, 10, 35, 60, 99] {
                same(&bytes, &k, ts);
            }
        }
    }
}

/// A block as it is stored, with a table still to be made.
fn stored() -> Vec<u8> {
    let mut b = BlockBuilder::new();
    (numbered(40, 3).iter()).for_each(|k| add(&mut b, k, 5, &[1; 100]));
    b.finish().to_vec()
}

#[test]
fn a_table_is_made_only_as_the_trailer_says() {
    let good = stored();
    let (n, room_for) = (good.len(), room(&good));
    assert_eq!(room_for, 15 + 40 * (2 + 2));
    // `room` bytes behind the block, after `at` was set to `byte`.
    let made = |at: usize, byte: u8, more: usize| {
        let mut page = good.clone();
        page[at] = byte;
        page.resize(n + more, 0);
        fill(&mut page, n).is_ok()
    };
    assert!(made(n - 1, 15, room_for));
    assert!(!made(n - 1, 15, room_for - 1) && !made(n - 1, 15, room_for + 1));
    assert!(
        !made(n - 1, 14, room_for),
        "another prefix than it has room for"
    );
    // Fewer entries than there are, more, and none.
    assert!(!made(n - 4, 39, room_for - 4) && !made(n - 4, 41, room_for + 4));
    assert!(!made(n - 4, 0, 15));
    // No such width, one that is said to be made already, and no table.
    assert!(!made(n - 2, PLANNED | 3, room_for + 40) && !made(n - 2, 2, room_for));
    assert!(!made(n - 2, 2, 0) && made(n - 2, 0, 0) && !made(n - 2, 0, 1));
    assert!(!made(n - 8, 0xFF, room_for), "more restarts than bytes");
    assert!(fill(&mut good.clone(), n + 1).is_err() && fill(&mut good.clone(), 3).is_err());
    assert_eq!(room(&good[..3]), 0);
}

#[test]
fn a_damaged_block_never_panics_a_decoder() {
    let good = stored();
    for i in 0..good.len() {
        for flip in [0x01, 0x40, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[i] ^= flip;
            let more = room(&bad);
            bad.resize(good.len() + more, 0);
            if fill(&mut bad, good.len()).is_ok()
                && let Ok(b) = Block::open(&bad)
            {
                (numbered(40, 3).iter()).for_each(|k| drop(b.find(k, 5)));
            }
        }
    }
}

#[test]
fn a_shape_reaches_its_bounds_and_no_further() {
    let two = [KeySize { len: 9, common: 6 }; 2];
    let of = |bytes| Shape::of(&two, bytes).map(|s| (s.prefix, s.width));
    // Six bytes of prefix, and two entries of four: a tenth of 140.
    assert_eq!((of(139), of(140)), (None, Some((6, 2))));
    assert_eq!((of(0xFFFF), of(0x1_0000)), (Some((6, 2)), None));
    let apart = [KeySize { len: 9, common: 0 }; 2];
    let of = |bytes| Shape::of(&apart, bytes).map(|s| (s.prefix, s.width));
    assert_eq!((of(79), of(80)), (None, Some((0, 2))));
    // An empty builder takes an entry of any size.
    let (kind, value) = (Kind::Put, &[0; 5_000]);
    let (key, ts) = (&b"k"[..], 1);
    let e = EntryRef {
        key,
        ts,
        kind,
        value,
    };
    let mut b = BlockBuilder::limited(4_096);
    assert!(b.fits(&e));
    b.add(&e);
    assert!(!b.fits(&e));
}

/// 30 bytes under an integer key are a common row, and get a table; 8 bytes do not.
#[test]
fn small_rows_get_a_table_and_tiny_ones_none() {
    let of = |value: usize| {
        let mut b = BlockBuilder::new();
        let keys = numbered(200, 2);
        keys.iter().for_each(|k| add(&mut b, k, 5, &vec![1; value]));
        shape(&page(b.finish())).is_some()
    };
    assert!(of(30) && !of(8));
}

#[test]
fn a_builder_told_so_makes_no_table() {
    let keys = numbered(200, 2);
    let of = |on: bool| {
        let mut b = BlockBuilder::new().tables(on);
        keys.iter().for_each(|k| add(&mut b, k, 5, &[1; 100]));
        page(b.finish())
    };
    let (with, without) = (of(true), of(false));
    assert_eq!((shape(&with).is_some(), shape(&without)), (true, None));
    let find =
        |page: &[u8], k: &[u8]| format!("{:?}", Block::open(page).unwrap().find(k, 5).unwrap());
    assert!(keys.iter().all(|k| find(&with, k) == find(&without, k)));
}

/// Two keys, the second with `shared` bytes of the first and `own` of its own, in a block that
/// says both begin with three bytes.
#[test]
fn a_key_without_the_prefix_is_refused() {
    let made = |shared: u8, own: &[u8]| {
        let mut b = vec![0, 4, 0];
        b.extend_from_slice(b"abcX");
        b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 5, Kind::Put as u8]);
        b.extend_from_slice(&[shared, own.len() as u8, 0]);
        b.extend_from_slice(own);
        b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 5, Kind::Put as u8]);
        b.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
        b.extend_from_slice(&[2, 0, PLANNED | 2, 3]);
        let n = b.len();
        b.resize(n + room(&b), 0);
        fill(&mut b, n).is_ok()
    };
    assert!(made(0, b"abcY") && made(1, b"bcY") && made(2, b"cY") && made(3, b"Y"));
    assert!(made(1, b"bc") && made(3, b""));
    assert!(!made(0, b"abdY") && !made(1, b"bdY") && !made(2, b"dY"));
    assert!(!made(0, b"ab") && !made(1, b"b") && !made(2, b""));
}
