//! What each edit does, and when it is refused.

use super::*;

#[test]
fn a_fold_attaches_what_was_sealed_and_leaves_the_rest_behind() {
    let mut set = ready(&[A, B, C]);
    fold(
        &mut set,
        20,
        [(A, seal(10, 20, &[1])), (C, seal(10, 20, &[]))],
    );
    assert_eq!(set.position(), 20);
    assert_eq!(numbers(&set, A), [1]);
    let at = |set: &IndexSet, key| {
        let i = set.get(key).unwrap();
        (i.reached, i.behind, i.usable(50))
    };
    assert_eq!(at(&set, A), (20, false, Ok(())));
    // Nothing changed it: it reaches the fold all the same.
    assert_eq!(at(&set, C), (20, false, Ok(())));
    assert_eq!(at(&set, B), (10, true, Err(Unusable::Behind)));
    refused(&mut set, |s| s.fold(20, BTreeMap::new()).map(drop));

    // One that others need not wait for, and ones that would hide a gap.
    refused(&mut set, |s| catch_up(s, A, seal(20, 20, &[2])));
    refused(&mut set, |s| catch_up(s, B, seal(20, 20, &[2])));
    let late = set.clone();
    fold(
        &mut set,
        30,
        [(A, seal(20, 30, &[])), (C, seal(20, 30, &[]))],
    );
    refused(&mut set, |s| catch_up(s, B, seal(10, 20, &[2])));
    catch_up(&mut set, B, seal(10, 30, &[2, 3])).unwrap();
    assert_eq!(at(&set, B), (30, false, Ok(())));
    assert_eq!(numbers(&set, B), [2, 3]);

    // Or with the next fold, if it gets that far.
    for (to, left, now) in [
        (30, None, (30, false, Ok(()))),
        (20, Some(Why::Stale), (10, true, Err(Unusable::Behind))),
    ] {
        let mut set = late.clone();
        let of = seals(&set, [(A, seal(20, 30, &[4])), (B, seal(10, to, &[5, 6]))]);
        let got: Vec<_> = set
            .fold(30, of)
            .unwrap()
            .iter()
            .map(|r| (r.index, r.why))
            .collect();
        assert_eq!(got, Vec::from_iter(left.map(|why| (B, why))));
        assert_eq!(at(&set, B), now);
        assert_eq!(at(&set, A).0, 30, "another's seal does not suffer");
        assert_eq!(at(&set, C), (20, true, Err(Unusable::Behind)));
    }
}

#[test]
fn a_fold_never_waits_for_an_index() {
    let mut set = ready(&[A, B]);
    let all: Vec<u64> = (0..MAX_SEGMENTS as u64).collect();
    fold(
        &mut set,
        20,
        [(A, seal(10, 20, &all)), (B, seal(10, 20, &[]))],
    );
    set.invalidate(B).unwrap();
    let of = seals(&set, [A, B, C].map(|k| (k, seal(20, 30, &[99]))));
    let left: Vec<_> = set.fold(30, of).unwrap();
    let left: Vec<_> = left.into_iter().map(|r| (r.index, r.why)).collect();
    assert_eq!(left, [(A, Why::Full), (B, Why::Invalid), (C, Why::Dropped)]);
    assert_eq!(set.get(A).unwrap().usable(99), Err(Unusable::Behind));
    assert_eq!(set.get(B).unwrap().usable(99), Err(Unusable::Invalid));
    assert!(!set.get(B).unwrap().behind);
    refused(&mut set, |s| catch_up(s, A, seal(20, 30, &[99])));
    refused(&mut set, |s| catch_up(s, B, seal(20, 30, &[99])));

    // A merge makes room, and it catches up.
    let sources: Vec<_> = all.iter().map(|n| segment(*n).id()).collect();
    set.merge(A, &merge(&sources[..2], segment(500), 0))
        .unwrap();
    catch_up(&mut set, A, seal(20, 30, &[99])).unwrap();
    assert_eq!(numbers(&set, A)[..2], [500, 2]);
    assert_eq!(numbers(&set, A).len(), MAX_SEGMENTS);
    assert_eq!(set.get(A).unwrap().usable(99), Ok(()));
}

#[test]
fn a_merge_takes_the_place_of_its_sources() {
    let mut set = ready(&[A]);
    fold(&mut set, 20, [(A, seal(10, 20, &[1, 2, 3]))]);
    // One sealed meanwhile stays after it.
    fold(&mut set, 30, [(A, seal(20, 30, &[4]))]);
    let id = |n| segment(n).id();
    refused(&mut set, |s| s.merge(A, &merge(&[], segment(9), 0)));
    refused(&mut set, |s| {
        s.merge(A, &merge(&[id(1), id(3)], segment(9), 0))
    });
    refused(&mut set, |s| {
        s.merge(A, &merge(&[id(3), id(2)], segment(9), 0))
    });
    refused(&mut set, |s| {
        s.merge(A, &merge(&[id(4), id(5)], segment(9), 0))
    });
    refused(&mut set, |s| s.merge(B, &merge(&[id(1)], segment(9), 0)));
    set.merge(A, &merge(&[id(2), id(3)], segment(9), 25))
        .unwrap();
    assert_eq!(numbers(&set, A), [1, 9, 4]);
    let index = set.get(A).unwrap();
    assert_eq!((index.horizon, index.reached), (25, 30));
    assert_eq!(index.usable(24), Err(Unusable::TooOld));
    assert_eq!(index.usable(25), Ok(()));
    // A lower horizon brings no version back.
    set.merge(A, &merge(&[id(1)], segment(8), 3)).unwrap();
    assert_eq!(set.get(A).unwrap().horizon, 25);
    // The deposed leader's merge of the same segments.
    refused(&mut set, |s| {
        s.merge(A, &merge(&[id(2), id(3)], segment(7), 0))
    });
}

#[test]
fn a_build_puts_the_old_rows_first() {
    let mut set = IndexSet::new(7, 10);
    refused(&mut set, |s| s.create(A, b"1", 5, 11).map(drop));
    let first = set.create(A, b"1", 15, 10).unwrap();
    refused(&mut set, |s| s.create(A, b"1", 5, 10).map(drop));
    assert_eq!(set.get(A).unwrap().usable(99), Err(Unusable::Building));
    fold(&mut set, 20, [(A, seal(10, 20, &[5]))]);
    let many = (0..MAX_SEGMENTS as u64).map(segment).collect();
    refused(&mut set, |s| s.complete(A, first, many));
    // Behind and being built are two things: it still has to catch up once built.
    set.fold(30, BTreeMap::new()).unwrap();
    set.complete(A, first, vec![segment(1), segment(2)])
        .unwrap();
    assert_eq!(numbers(&set, A), [1, 2, 5]);
    assert_eq!(set.get(A).unwrap().usable(99), Err(Unusable::Behind));
    refused(&mut set, |s| s.complete(A, first, vec![]));
    catch_up(&mut set, A, seal(20, 30, &[6])).unwrap();
    assert_eq!(set.get(A).unwrap().usable(99), Ok(()));
    // No version from before the rows were read, whatever was sealed since.
    assert_eq!(set.get(A).unwrap().horizon, 20);

    set.invalidate(A).unwrap();
    assert!(set.packs().is_empty());
    refused(&mut set, |s| s.rebuild(A, b"2", 40, 31).map(drop));
    // A fold went by since it was decided from where to read the log.
    set.rebuild(A, b"2", 40, 20).unwrap();
    let index = set.get(A).unwrap();
    assert_eq!((index.state, index.behind), (State::Building, true));
    set.rebuild(A, b"2", 40, 30).unwrap();
    let index = set.get(A).unwrap();
    assert_eq!((index.state, index.behind), (State::Building, false));
    assert_eq!((&*index.about, index.built_from), (&b"2"[..], 40));
    assert!(set.remove(A));
    assert!(!set.remove(A));
    refused(&mut set, |s| s.rebuild(A, b"2", 40, 30).map(drop));
    refused(&mut set, |s| s.invalidate(A));
}

/// What a build wrote is in the set at once, for nobody to delete, and of the index when it is complete.
#[test]
fn a_build_is_kept_as_it_is_written() {
    let mut set = IndexSet::new(7, 10);
    let first = set.create(A, b"1", 15, 10).unwrap();
    let kept = |set: &IndexSet, of: &[u64]| {
        let packs = of.iter().map(|n| segment(*n).at.pack).collect();
        assert_eq!(set.packs(), packs);
        let bytes = set.encode(&mac()).unwrap();
        assert!(bytes.len() <= set.weight());
        assert_eq!(&IndexSet::decode(7, &bytes, &mac()).unwrap(), set);
    };
    set.build(A, first, segment(1)).unwrap();
    fold(&mut set, 20, [(A, seal(10, 20, &[9]))]);
    set.build(A, first, segment(5)).unwrap();
    refused(&mut set, |s| s.build(A, first + 1, segment(13)));
    kept(&set, &[1, 5, 9]);
    assert_eq!(numbers(&set, A), [9]);

    // They count among what an index may have, for whatever comes next.
    let mut full = set.clone();
    let more = MAX_SEGMENTS as u64 - 3;
    (0..more).for_each(|n| full.build(A, first, segment(20 + n)).unwrap());
    refused(&mut full, |s| s.build(A, first, segment(100)));
    refused(&mut full, |s| s.complete(A, first, vec![segment(100)]));
    let late = seals(&full, [(A, seal(20, 30, &[100]))]);
    assert_eq!(full.fold(30, late).unwrap()[0].why, Why::Full);

    for gone in [
        |s: &mut IndexSet| s.rebuild(A, b"1", 25, 20).map(drop),
        |s: &mut IndexSet| s.invalidate(A),
        |s: &mut IndexSet| {
            s.fold(30, BTreeMap::new()).unwrap();
            s.change_log(3);
            Ok(())
        },
    ] {
        let mut set = set.clone();
        gone(&mut set).unwrap();
        kept(&set, &[]);
    }
    set.complete(A, first, vec![segment(6)]).unwrap();
    assert_eq!(numbers(&set, A), [1, 5, 6, 9]);
    kept(&set, &[1, 5, 6, 9]);
    refused(&mut set, |s| s.build(A, first, segment(13)));
}

/// What was made for a build that was given up is of no use to the next, also after the index was
/// dropped and made again.
#[test]
fn an_older_builds_work_is_refused() {
    for drop_it in [false, true] {
        let mut set = IndexSet::new(7, 10);
        let old = set.create(A, b"1", 5, 10).unwrap();
        let new = if drop_it {
            set.remove(A);
            set.create(A, b"1", 9, 10).unwrap()
        } else {
            set.rebuild(A, b"1", 9, 10).unwrap()
        };
        assert_ne!(old, new);
        refused(&mut set, |s| s.complete(A, old, vec![segment(1)]));
        set.complete(A, new, vec![segment(2)]).unwrap();
        let sealed = Seal {
            build: old,
            ..seal(10, 20, &[3])
        };
        let left = set.fold(20, BTreeMap::from([(A, sealed.clone())])).unwrap();
        assert_eq!((left[0].index, left[0].why), (A, Why::Stale));
        assert!(set.get(A).unwrap().behind);
        refused(&mut set, |s| s.catch_up(A, sealed));
        catch_up(&mut set, A, seal(10, 20, &[4])).unwrap();
        assert_eq!(numbers(&set, A), [2, 4]);
    }
}

#[test]
fn another_groups_log_has_none_of_what_an_index_lacks() {
    let mut set = ready(&[A, B]);
    fold(&mut set, 20, [(A, seal(10, 20, &[1]))]);
    // The other log's positions are lower.
    set.change_log(3);
    assert_eq!(set.get(A).unwrap().usable(50), Ok(()));
    assert_eq!(set.get(B).unwrap().usable(50), Err(Unusable::Invalid));
    let bytes = set.encode(&mac()).unwrap();
    assert_eq!(IndexSet::decode(7, &bytes, &mac()).unwrap(), set);
    fold(&mut set, 5, [(A, seal(3, 5, &[2]))]);
    assert_eq!(numbers(&set, A), [1, 2]);
    // Shifted, the positions go on from where the last log ended.
    let shifted = |set: &IndexSet| set.position().wrapping_add(set.shift());
    assert_eq!(shifted(&set), 22);
    set.change_log(1_000);
    assert_eq!(shifted(&set), 22);
    let child = set.split(8, BTreeMap::new()).unwrap();
    assert_eq!((child.log(), child.shift()), (2, set.shift()));

    // A seal of the old log, from and to positions that the new one has too.
    let mut set = ready(&[A]);
    set.change_log(10);
    let old = seal(10, 20, &[1]);
    let left = set.fold(20, BTreeMap::from([(A, old.clone())])).unwrap();
    assert_eq!((left[0].index, left[0].why), (A, Why::Stale));
    refused(&mut set, |s| s.catch_up(A, old));
    catch_up(&mut set, A, seal(10, 20, &[2])).unwrap();
    assert_eq!(numbers(&set, A), [2]);
}

#[test]
fn a_split_gives_each_side_its_keys_of_the_same_segments() {
    let keys = TestKeys::new();
    let key = |k: &str| [&1u64.to_be_bytes()[..], b"table-01", k.as_bytes()].concat();
    let bound = |k: &str, role| Some(Bound::seal(&key(k), role, &keys).unwrap());
    let mut set = ready(&[A, C]);
    fold(
        &mut set,
        20,
        [(A, seal(10, 20, &[1, 2])), (C, seal(10, 20, &[3]))],
    );
    let m = |role| bound("middle", role);
    let left = set
        .split(8, BTreeMap::from([(A, (None, m(Role::SearchEnd)))]))
        .unwrap();
    let right = BTreeMap::from([(A, (m(Role::SearchStart), None)), (C, (None, None))]);
    let right = set.split(9, right).unwrap();
    assert_eq!(
        (left.bucket(), right.bucket(), right.position()),
        (8, 9, 20)
    );
    assert_eq!(left.indexes().len(), 1);
    let end = left.get(A).unwrap().end.as_ref().unwrap();
    assert_eq!(end.open(Role::SearchEnd, &keys).unwrap(), key("middle"));
    assert!(end.open(Role::SearchStart, &keys).is_err());
    assert_eq!(numbers(&right, A), numbers(&left, A));
    assert_eq!(right.get(C), set.get(C));
    // The packs are still the parent's.
    assert!(left.packs().iter().all(|p| p.bucket == 7));
    assert!(right.packs().is_superset(&left.packs()));
    let gone = BTreeMap::from([(B, (None, None))]);
    assert!(matches!(set.split(8, gone), Err(Error::Stale(_))));

    // No byte of a key past the ids is in clear.
    let bytes = right.encode(&mac()).unwrap();
    assert!(!bytes.windows(6).any(|w| w == b"middle"));
    // An index built anew keeps its keys.
    let mut right = right;
    let start = right.get(A).unwrap().start.clone();
    right.rebuild(A, b"1", 20, 20).unwrap();
    assert_eq!(right.get(A).unwrap().start, start);
}

/// A seal written over a merge that the set lacks brings it, or is not taken.
#[test]
fn a_seal_brings_the_merge_it_was_written_over() {
    let id = |n| segment(n).id();
    let over = |sources: &[u64], to| {
        let sources: Vec<_> = sources.iter().map(|n| id(*n)).collect();
        Seal {
            merge: Some(merge(&sources, segment(9), 17)),
            ..seal(to - 10, to, &[10])
        }
    };
    let mut set = ready(&[A, B]);
    fold(
        &mut set,
        20,
        [(A, seal(10, 20, &[1, 2, 3])), (B, seal(10, 20, &[4]))],
    );
    fold(
        &mut set,
        30,
        [(A, over(&[1, 2], 30)), (B, seal(20, 30, &[]))],
    );
    assert_eq!(numbers(&set, A), [9, 3, 10]);
    assert_eq!(set.get(A).unwrap().horizon, 20);
    // Its sources are gone: with those that are there it would be wrong.
    for sources in [&[1, 2][..], &[]] {
        let mut set = set.clone();
        let of = seals(&set, [(A, over(sources, 40)), (B, seal(30, 40, &[]))]);
        let left = set.fold(40, of).unwrap();
        assert_eq!((left.len(), left[0].index, left[0].why), (1, A, Why::Stale));
        assert_eq!(numbers(&set, A), [9, 3, 10]);
        refused(&mut set, |s| catch_up(s, A, over(sources, 40)));
        catch_up(&mut set, A, over(&[3], 40)).unwrap();
        assert_eq!(numbers(&set, A), [9, 9, 10, 10]);
    }

    // It makes the room it needs.
    let most = MAX_SEGMENTS as u64;
    let all: Vec<u64> = (101..100 + most).collect();
    fold(
        &mut set,
        40,
        [(A, seal(30, 40, &[])), (B, seal(30, 40, &all))],
    );
    let mut full = set.clone();
    let of = seals(&set, [(B, over(&[101], 50)), (A, seal(40, 50, &[]))]);
    assert_eq!(full.fold(50, of).unwrap()[0].why, Why::Full);
    fold(
        &mut set,
        50,
        [(B, over(&[101, 102], 50)), (A, seal(40, 50, &[]))],
    );
    assert_eq!(numbers(&set, B).len(), MAX_SEGMENTS);
}

#[test]
fn a_rebuild_is_for_the_same_keys() {
    let keys = TestKeys::new();
    let bound = |k: &[u8], role| Some(Bound::seal(k, role, &keys).unwrap());
    let bounds = (
        bound(b"from", Role::SearchStart),
        bound(b"to", Role::SearchEnd),
    );
    let set = ready(&[A]);
    let mut set = set.split(8, BTreeMap::from([(A, bounds.clone())])).unwrap();
    set.rebuild(A, b"1", 7, 10).unwrap();
    let index = set.get(A).unwrap();
    assert_eq!((index.start.clone(), index.end.clone()), bounds);
}

/// An index that is built anew needs only the room that it has, unless what is said of it grew.
#[test]
fn a_rebuild_takes_the_room_of_what_was_there() {
    let long = |n: usize| vec![b'1'; n];
    let mut set = ready(&[]);
    // Of two as long as this only one fits.
    let most = MAX_BYTES / 3;
    let build = set.create(A, &long(most), 7, 10).unwrap();
    assert!(set.fits(A, &long(most)) && !set.fits(B, &long(most)));
    let anew = set.rebuild(A, &long(most), 8, 10).unwrap();
    assert_ne!(build, anew);
    assert!(!set.fits(A, &long(2 * most)));
    refused(&mut set, |s| {
        s.rebuild(A, &long(2 * most), 9, 10).map(|_| ())
    });
}
