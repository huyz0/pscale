use std::ops::Bound::{Excluded, Included, Unbounded};

use super::*;

fn ts(n: u64) -> Timestamp {
    Timestamp::from_u64(n)
}

#[test]
fn a_read_sees_the_newest_version_at_or_before_its_timestamp() {
    let mut m = Memtable::new();
    m.apply(b"k", ts(10), Some(b"a")).unwrap();
    m.apply(b"k", ts(20), Some(b"b")).unwrap();
    assert_eq!(m.get(b"k", ts(9)), None);
    assert_eq!(m.get(b"k", ts(10)).unwrap().value, Some(&b"a"[..]));
    assert_eq!(m.get(b"k", ts(19)).unwrap().value, Some(&b"a"[..]));
    assert_eq!(
        m.get(b"k", ts(20)).unwrap(),
        VersionRef {
            ts: ts(20),
            value: Some(b"b")
        }
    );
    assert_eq!(m.get(b"other", Timestamp::MAX), None);
}

#[test]
fn a_delete_is_a_visible_tombstone() {
    let mut m = Memtable::new();
    m.apply(b"k", ts(10), Some(b"a")).unwrap();
    m.apply(b"k", ts(20), None).unwrap();
    assert_eq!(
        m.get(b"k", ts(25)),
        Some(VersionRef {
            ts: ts(20),
            value: None
        })
    );
    assert_eq!(m.latest(b"k").unwrap().ts, ts(20));
    assert_eq!(m.latest(b"nope"), None);
    assert_eq!(m.scan(Unbounded, Unbounded, ts(25)).count(), 0);
    assert_eq!(m.scan(Unbounded, Unbounded, ts(15)).count(), 1);
}

#[test]
fn versions_out_of_order_are_refused() {
    let mut m = Memtable::new();
    m.apply(b"k", ts(10), Some(b"a")).unwrap();
    let err = m.apply(b"k", ts(10), Some(b"b")).unwrap_err();
    assert_eq!(
        err,
        ApplyError::OutOfOrder {
            ts: ts(10),
            newest: ts(10)
        }
    );
    assert!(err.to_string().contains("not above"));
    assert_eq!(
        m.apply(b"j", Timestamp::MAX, None),
        Err(ApplyError::ReservedTimestamp)
    );
    assert!(ApplyError::ReservedTimestamp.to_string().contains("MAX"));
    assert_eq!(m.versions(), 1);
}

#[test]
fn scans_respect_bounds_and_report_newer_versions() {
    let mut m = Memtable::new();
    for (k, t) in [(&b"a"[..], 1), (b"b", 2), (b"c", 3), (b"d", 4)] {
        m.apply(k, ts(t), Some(k)).unwrap();
    }
    m.apply(b"b", ts(9), Some(b"B")).unwrap();
    let keys: Vec<_> = m
        .scan(Included(&b"b"[..]), Excluded(&b"d"[..]), ts(5))
        .collect();
    assert_eq!(keys, vec![(&b"b"[..], &b"b"[..]), (&b"c"[..], &b"c"[..])]);
    let entries: Vec<_> = m
        .scan_versions(Excluded(&b"a"[..]), Unbounded, ts(2))
        .collect();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].key, b"b");
    assert_eq!(entries[0].visible.unwrap().ts, ts(2));
    assert_eq!(entries[0].newest, ts(9), "a newer version is reported");
    assert_eq!(entries[1].visible, None, "c is invisible at 2 but present");
    assert_eq!(entries[1].newest, ts(3));
}

#[test]
fn prune_keeps_what_readers_at_the_horizon_can_see() {
    let mut m = Memtable::new();
    m.apply(b"k", ts(10), Some(b"a")).unwrap();
    m.apply(b"k", ts(20), Some(b"b")).unwrap();
    m.apply(b"k", ts(30), Some(b"c")).unwrap();
    m.apply(b"gone", ts(5), Some(b"x")).unwrap();
    m.apply(b"gone", ts(6), None).unwrap();
    m.apply(b"young", ts(40), Some(b"y")).unwrap();
    let before = m.bytes();
    assert_eq!(m.prune(ts(25)), 3, "k@10 and both versions of gone");
    assert!(m.bytes() < before);
    assert_eq!(m.versions(), 3);
    assert_eq!(m.get(b"k", ts(25)).unwrap().value, Some(&b"b"[..]));
    assert_eq!(m.get(b"k", ts(30)).unwrap().value, Some(&b"c"[..]));
    assert_eq!(m.latest(b"gone"), None);
    assert_eq!(m.get(b"young", ts(40)).unwrap().value, Some(&b"y"[..]));
}

#[test]
fn bytes_follow_what_is_held() {
    let mut m = Memtable::new();
    assert_eq!(m.bytes(), 0);
    m.apply(b"key", ts(1), Some(b"value")).unwrap();
    assert_eq!(m.bytes(), 3 + 5 + VERSION_OVERHEAD);
    m.apply(b"key", ts(2), None).unwrap();
    assert_eq!(m.bytes(), 3 + 5 + 2 * VERSION_OVERHEAD);
    m.prune(Timestamp::MAX);
    assert_eq!(m.bytes(), 0);
}

#[test]
fn empty_and_inverted_ranges_yield_nothing() {
    let mut m = Memtable::new();
    m.apply(b"b", ts(1), Some(b"v")).unwrap();
    let at = Timestamp::MAX;
    assert_eq!(
        m.scan(Included(&b"c"[..]), Excluded(&b"a"[..]), at).count(),
        0
    );
    assert_eq!(
        m.scan(Included(&b"b"[..]), Excluded(&b"b"[..]), at).count(),
        0
    );
    assert_eq!(
        m.scan(Excluded(&b"b"[..]), Included(&b"b"[..]), at).count(),
        0
    );
    assert_eq!(
        m.scan(Excluded(&b"b"[..]), Excluded(&b"b"[..]), at).count(),
        0
    );
    assert_eq!(
        m.scan_versions(Included(&b"b"[..]), Included(&b"b"[..]), at)
            .count(),
        1
    );
    assert_eq!(
        m.scan(Included(&b"c"[..]), Included(&b"a"[..]), at).count(),
        0
    );
}
