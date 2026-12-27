use std::ops::Bound::{Excluded, Included, Unbounded};

use pscale_sim::Entropy;

use super::*;
use crate::keys::KeyId;
use crate::txn::WriteSet;

/// Every key of up to two bytes out of four, and one longer.
fn keys() -> Vec<Vec<u8>> {
    let mut all = vec![vec![]];
    for a in 0..4 {
        all.push(vec![a]);
        for b in 0..4 {
            all.push(vec![a, b]);
            all.push(vec![a, b, 0]);
        }
    }
    all.sort();
    all
}

fn check(r: &Reads) {
    let all: Vec<_> = r
        .ranges
        .iter()
        .map(|(s, e)| (s.clone(), e.clone()))
        .collect();
    assert_eq!(
        Reads::from_ranges(all).as_ref(),
        Some(r),
        "in order and apart"
    );
}

#[test]
fn covers_what_was_read_and_no_more_while_there_is_room() {
    let all = keys();
    for seed in 0..2_000 {
        let mut e = Entropy::new(seed);
        let mut pick = || all[e.below(all.len() as u64) as usize].clone();
        let (mut r, mut read) = (Reads::default(), vec![false; all.len()]);
        let mut e = Entropy::new(seed + 1_000_000);
        for _ in 0..6 {
            let (a, b) = (pick(), pick());
            let start = match e.below(5) {
                0 => Unbounded,
                1 | 2 => Excluded(&a[..]),
                _ => Included(&a[..]),
            };
            let end = match e.below(8) {
                0 => Unbounded,
                1..=4 => Excluded(&b[..]),
                _ => Included(&b[..]),
            };
            if e.below(2) == 0 {
                r.point(&a);
                read[all.iter().position(|k| *k == a).unwrap()] = true;
            } else {
                r.range(start, end);
                for (k, read) in all.iter().zip(&mut read) {
                    *read |= std::ops::RangeBounds::<[u8]>::contains(&(start, end), &k[..]);
                }
            }
            check(&r);
            for (k, read) in all.iter().zip(&read) {
                assert_eq!(r.covers(k), *read, "seed {seed}: {k:?} in {r:?}");
                let around = r.around(Included(k));
                assert_eq!(around.is_some(), *read, "seed {seed}: {k:?} in {r:?}");
                let within = |(s, e)| std::ops::RangeBounds::<[u8]>::contains(&(s, e), &k[..]);
                assert_eq!(r.bounds().any(within), *read, "seed {seed}: {k:?} in {r:?}");
            }
        }
    }
}

/// AC-64.
#[test]
fn many_reads_take_bounded_room_and_none_is_forgotten() {
    for long in [8, 300, 8_000] {
        let mut e = Entropy::new(long as u64);
        let mut r = Reads::default();
        let mut read = Vec::new();
        for _ in 0..5_000 {
            let mut k = vec![b'k'; long];
            k[long - 4..].copy_from_slice(&(e.next_u64() as u32).to_be_bytes());
            r.point(&k);
            assert!(r.bytes <= MAX_READ_BYTES, "{}", r.bytes);
            read.push(k);
        }
        check(&r);
        assert!(read.iter().all(|k| r.covers(k)));
    }
}

#[test]
fn whether_it_covers_any_does_not_depend_on_who_is_gone_through() {
    let all = keys();
    let mut found = [0; 2];
    for seed in 0..2_000 {
        let mut e = Entropy::new(seed);
        let mut r = Reads::default();
        for _ in 0..e.below(4) {
            let [a, b] = [(); 2].map(|()| &all[e.below(all.len() as u64) as usize]);
            match e.below(2) {
                0 => r.point(a),
                _ => r.range(Included(a), Excluded(b)),
            }
        }
        let some = e.below(8);
        let picked = all.iter().filter(|_| e.below(8) < some);
        let writes: Vec<Write> = picked.map(|k| (k[..].into(), None)).collect();
        let any = writes.iter().any(|(k, _)| r.covers(k));
        assert_eq!(r.covers_any(&writes), any, "{r:?} {writes:?}");
        // All in one sheet or two.
        let mut filled = WriteSet::default();
        let half = e.below(writes.len() as u64 + 1) as usize;
        for part in [&writes[..half], &writes[half..]] {
            let mut sheet = pscale_bucket::SheetWriter::default();
            for (k, _) in part {
                sheet.push(k, b"v");
            }
            if let Some(sheet) = sheet.take() {
                filled.put_sheet(&std::sync::Arc::new(sheet));
            }
        }
        assert_eq!(filled.has_any(&r), any, "{r:?} {writes:?}");
        for backwards in [false, true] {
            let mut set = WriteSet::default();
            let mut keys: Vec<_> = writes.iter().map(|w| &w.0).collect();
            if backwards {
                keys.reverse();
            }
            keys.iter()
                .for_each(|k| set.put(KeyId::default(), None, k, None));
            assert_eq!(set.has_any(&r), any);
            set.put_in_order();
            assert_eq!(set.has_any(&r), any);
        }
        found[usize::from(any)] += 1;
    }
    assert!(found.iter().all(|n| *n > 200), "{found:?}");
}

/// Nothing is joined before it must be, and what is charged is what it holds.
#[test]
fn it_holds_every_range_as_long_as_it_may() {
    let mut r = Reads::default();
    assert_eq!(r.memory(), 0);
    r.point(b"a");
    let one = RANGE_BYTES + RANGE_OVERHEAD + 1;
    assert_eq!(r.memory(), one);
    // One key more, however its end is said.
    r.range(Included(b"c"), Excluded(b"c\0"));
    assert_eq!(r.memory(), 2 * one);
    r.range(Included(b"ef"), Excluded(b"ghi"));
    assert_eq!(r.memory(), 3 * one + 4);

    let len = 7;
    let most = MAX_READ_BYTES / (RANGE_BYTES + len);
    assert_eq!(most * (RANGE_BYTES + len), MAX_READ_BYTES);
    let mut r = Reads::default();
    for i in 1..=most {
        r.point(&(2 * i as u64).to_be_bytes()[8 - len..]);
    }
    assert_eq!((r.len(), r.bytes), (most, MAX_READ_BYTES));
    // It ends with half of the room, and joins no more then.
    r.point(&(2 * (most + 1) as u64).to_be_bytes()[8 - len..]);
    assert!(r.len() < most);
    assert_eq!(r.bytes, MAX_READ_BYTES / 2);

    // One alone has nobody to be joined with.
    let mut r = Reads::default();
    let long = vec![b'k'; MAX_READ_BYTES + 1];
    r.point(&long);
    assert!(r.covers(&long) && !r.covers(&long[1..]));
}

#[test]
fn two_tables_are_joined_last() {
    let mut r = Reads::default();
    let key = |t: u8, i: u32| [&[t; 8][..], &i.to_be_bytes()].concat();
    r.point(&key(1, 0));
    r.point(&key(20, 0));
    for i in 0..5_000 {
        r.point(&key(9, i * 2));
    }
    assert!(r.covers(&key(1, 0)) && r.covers(&key(9, 4_000)) && r.covers(&key(20, 0)));
    assert!(!r.covers(&key(1, 1)) && !r.covers(&key(5, 0)) && !r.covers(&key(15, 0)));
    assert!(r.len() > 100, "{}", r.len());
}

#[test]
fn a_key_read_again_costs_nothing() {
    let mut r = Reads::default();
    r.range(Included(b"b"), Excluded(b"d"));
    r.point(b"a");
    let had = r.clone();
    for k in [&b"a"[..], b"b", b"c"] {
        r.point(k);
    }
    r.range(Excluded(b"b"), Included(b"c"));
    r.range(Included(b"c"), Excluded(b"a"));
    assert_eq!(r, had);
    assert_eq!((r.len(), r.first_key()), (2, Some(&b"a"[..])));
    // Chunk after chunk is one range.
    r.range(Included(b"d"), Unbounded);
    assert_eq!(r.len(), 2);
    assert!(r.covers(b"zz"));
}

#[test]
fn a_record_with_ranges_that_touch_or_are_out_of_order_is_refused() {
    let k = |s: &str| Box::<[u8]>::from(s.as_bytes());
    let ok = |all: Vec<(Box<[u8]>, End)>| Reads::from_ranges(all).is_some();
    assert!(ok(vec![(k("a"), End::Itself), (k("b"), End::Open)]));
    assert!(!ok(vec![
        (k("a"), End::Before(k("b"))),
        (k("b"), End::Itself)
    ]));
    assert!(!ok(vec![(k("b"), End::Itself), (k("a"), End::Itself)]));
    assert!(!ok(vec![(k("a"), End::Open), (k("b"), End::Itself)]));
    assert!(!ok(vec![(k("a"), End::Itself), (k("a"), End::Itself)]));
    assert!(!ok(vec![(k("b"), End::Before(k("b")))]));
    assert!(!ok(vec![(k("a"), End::Itself), (k("a\0"), End::Itself)]));
}
