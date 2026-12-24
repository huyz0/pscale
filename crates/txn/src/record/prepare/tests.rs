use std::collections::BTreeMap;
use std::ops::Bound;

use proptest::prelude::*;

use super::*;

fn bytes() -> impl Strategy<Value = Box<[u8]>> {
    proptest::collection::vec(any::<u8>(), 0..6).prop_map(Vec::into_boxed_slice)
}

fn branch() -> impl Strategy<Value = Branch> {
    any::<(u64, u64, u64)>().prop_map(|(group, term, id)| Branch { group, term, id })
}

fn mode() -> impl Strategy<Value = LockMode> {
    use LockMode::{KeyShare, NoKeyUpdate, Share, Update};
    prop_oneof![Just(KeyShare), Just(Share), Just(NoKeyUpdate), Just(Update)]
}

/// Of each key: whether it is written, with what, and how it is locked.
type Touched = (Option<Option<Box<[u8]>>>, Option<LockMode>);

fn prepare() -> impl Strategy<Value = Prepare> {
    let write = proptest::option::of(proptest::option::of(bytes()));
    let touched = (write, proptest::option::of(mode()));
    let keys = proptest::collection::btree_map(bytes(), touched, 0..8);
    let others = proptest::collection::vec(branch(), 0..4);
    let moves = proptest::collection::vec((bytes(), proptest::option::of(bytes())), 0..4);
    let ts = any::<u64>().prop_map(Timestamp::from_u64);
    let serial = proptest::option::of(serial());
    (branch(), branch(), others, ts, keys, moves, serial).prop_map(
        |(branch, decider, others, ts, keys, moves, serial)| {
            let keys: BTreeMap<Box<[u8]>, Touched> = keys;
            let writes = keys
                .iter()
                .filter_map(|(k, t)| Some((k.clone(), t.0.clone()?)));
            let locks = keys.iter().filter_map(|(k, t)| Some((k.clone(), t.1?)));
            Prepare {
                branch,
                decider,
                others,
                ts,
                writes: writes.collect(),
                locks: locks.collect(),
                moves,
                serial,
            }
        },
    )
}

fn bound() -> impl Strategy<Value = Bound<Box<[u8]>>> {
    use Bound::{Excluded, Included, Unbounded};
    let key = || bytes();
    prop_oneof![
        4 => key().prop_map(Included),
        4 => key().prop_map(Excluded),
        1 => Just(Unbounded)
    ]
}

fn serial() -> impl Strategy<Value = Serial> {
    let ranges = proptest::collection::vec((bound(), bound()), 0..6);
    (any::<u64>(), ranges).prop_map(|(at, ranges)| {
        let mut reads = Reads::default();
        for (a, b) in &ranges {
            let of = |b: &Bound<Box<[u8]>>| b.clone();
            let (a, b) = (of(a), of(b));
            reads.range(a.as_ref().map(|k| &**k), b.as_ref().map(|k| &**k));
        }
        let snapshot = Timestamp::from_u64(at);
        Serial { snapshot, reads }
    })
}

fn outcome() -> impl Strategy<Value = Outcome> {
    let ts = proptest::option::of((1..=u64::MAX).prop_map(Timestamp::from_u64));
    let others = proptest::collection::vec(branch(), 0..4);
    (branch(), any::<[u64; 3]>(), ts, others).prop_map(|(branch, n, commit_ts, others)| Outcome {
        branch,
        db: n[0],
        prepared_at: n[1],
        commit_ts,
        others,
        keep_from: n[2],
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// AC-2.
    #[test]
    fn records_decode_to_what_was_encoded(p in prepare(), o in outcome()) {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        p.encode_into(&mut a);
        o.encode_into(&mut b);
        prop_assert!(is_marked(&a) && is_marked(&b));
        prop_assert_eq!(Prepare::decode(&a), Some(p));
        prop_assert_eq!(Outcome::decode(&b), Some(o));
        prop_assert_eq!((Prepare::decode(&b), Outcome::decode(&a)), (None, None));
    }

    /// AC-2: no shorter or longer record is one.
    #[test]
    fn other_lengths_are_refused(p in prepare(), o in outcome(), cut in any::<prop::sample::Index>()) {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        p.encode_into(&mut a);
        o.encode_into(&mut b);
        prop_assert_eq!(Prepare::decode(&a[..cut.index(a.len())]), None);
        prop_assert_eq!(Outcome::decode(&b[..cut.index(b.len())]), None);
        a.push(0);
        b.push(0);
        prop_assert_eq!((Prepare::decode(&a), Outcome::decode(&b)), (None, None));
    }

    #[test]
    fn no_bytes_make_it_panic(b in proptest::collection::vec(any::<u8>(), 0..64), kind in 1u8..4) {
        let mut r = u64::MAX.to_be_bytes().to_vec();
        r.push(kind);
        r.extend(b);
        let _ = (Prepare::decode(&r), Outcome::decode(&r));
    }
}

fn a_prepare(writes: &[&[u8]], locks: &[&[u8]]) -> Prepare {
    let branch = Branch {
        group: 1,
        term: 2,
        id: 3,
    };
    Prepare {
        branch,
        decider: branch,
        others: vec![],
        ts: Timestamp::from_u64(5),
        writes: writes.iter().map(|k| (Box::from(*k), None)).collect(),
        locks: locks
            .iter()
            .map(|k| (Box::from(*k), LockMode::Share))
            .collect(),
        moves: vec![],
        serial: None,
    }
}

#[test]
fn keys_out_of_order_or_twice_are_refused() {
    let decoded = |p: &Prepare| {
        let mut b = Vec::new();
        p.encode_into(&mut b);
        Prepare::decode(&b).is_some()
    };
    assert!(decoded(&a_prepare(&[b"a", b"b"], &[b"c", b"d"])));
    assert!(!decoded(&a_prepare(&[b"b", b"a"], &[])));
    assert!(!decoded(&a_prepare(&[b"a", b"a"], &[])));
    assert!(!decoded(&a_prepare(&[], &[b"d", b"c"])));
    assert!(!decoded(&a_prepare(&[], &[b"c", b"c"])));
}

/// AC-61: a prepare below SERIALIZABLE has the bytes it always had, and one at that level says so
/// also when it read nothing.
#[test]
fn the_level_is_in_the_record() {
    let mut p = a_prepare(&[b"a"], &[]);
    let bytes = |p: &Prepare| {
        let mut b = Vec::new();
        p.encode_into(&mut b);
        b
    };
    let plain = bytes(&p);
    let mut had = vec![0xFF; 8];
    had.push(1);
    had.extend(
        [5u64, 1, 2, 3, 1, 2, 3]
            .iter()
            .flat_map(|v| v.to_be_bytes()),
    );
    // No other part, no move; one write without a lock, a delete of "a"; no lock.
    had.extend([0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, b'a']);
    had.extend([0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
    assert_eq!(plain, had);
    let snapshot = Timestamp::from_u64(4);
    let reads = Reads::default();
    p.serial = Some(Serial { snapshot, reads });
    assert_eq!(bytes(&p).len(), plain.len() + 12);
    assert_eq!(Prepare::decode(&bytes(&p)).unwrap().serial, p.serial);
}

/// With its own, a prepare names 64 groups at most.
#[test]
fn more_groups_than_may_be_are_refused() {
    // By hand: the writer asserts that it never names so many.
    let one = a_prepare(&[b"a"], &[]).branch;
    for (n, fits) in [(MAX_GROUPS - 1, true), (MAX_GROUPS, false)] {
        let mut b = vec![n as u8];
        (0..n).for_each(|_| put_branch(&mut b, &one));
        let read = Reader(&b).branches().map(|all| all.len());
        assert_eq!(read, fits.then_some(n));
    }
}

#[test]
fn a_locked_key_that_is_written_is_named_once() {
    let len = |p: &Prepare| {
        let mut b = Vec::new();
        p.encode_into(&mut b);
        b.len()
    };
    let long: &[u8] = &[7; 100];
    assert_eq!(
        len(&a_prepare(&[long], &[long])),
        len(&a_prepare(&[long], &[]))
    );
}
