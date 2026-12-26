use std::ops::Bound::{Excluded, Included, Unbounded};
use std::ops::ControlFlow;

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

/// A scan that asks for memory further on gives every entry once, however long it is.
#[test]
fn scans_of_every_length_give_each_entry_once() {
    let mut m = Memtable::new();
    for k in 0..110u8 {
        let value = vec![k; usize::from(k) * 9];
        m.apply(&[k], ts(1), Some(&value)).unwrap();
        if k % 7 == 0 {
            m.apply(&[k], ts(2), None).unwrap();
        }
    }
    for end in 0..=110u8 {
        let keys = m.scan_versions(Unbounded, Excluded(&[end][..]), ts(1));
        let keys: Vec<_> = keys.map(|e| (e.key[0], e.newest)).collect();
        let want: Vec<_> = (0..end)
            .map(|k| (k, ts(if k % 7 == 0 { 2 } else { 1 })))
            .collect();
        assert_eq!(keys, want);
        // By visits: what is visible at 2, up to where it is broken off, then the rest.
        let want: Vec<_> = (0..end).map(|k| (k, k % 7 != 0)).collect();
        for stop in [1, 4, 5, 6, 37, 200] {
            let mut scan = m.scan_versions(Unbounded, Excluded(&[end][..]), ts(2));
            let mut seen = Vec::new();
            for stop in [stop, usize::MAX] {
                let _ = scan.visit(|key, value, any| {
                    assert!(any && value.is_none_or(|v| v == vec![key[0]; v.len()]));
                    seen.push((key[0], value.is_some()));
                    if seen.len() == stop {
                        return ControlFlow::Break(());
                    }
                    ControlFlow::Continue(())
                });
            }
            assert_eq!(seen, want);
            assert!(scan.next().is_none());
        }
    }
}

#[test]
fn bytes_follow_what_is_held() {
    let mut m = Memtable::new();
    assert_eq!(m.bytes(), 0);
    m.apply(b"key", ts(1), Some(b"value")).unwrap();
    assert_eq!(m.bytes(), 3 + 5 + VERSION_OVERHEAD);
    m.apply(b"key", ts(2), None).unwrap();
    assert_eq!(m.bytes(), 3 + 5 + 2 * VERSION_OVERHEAD);
    m.apply(b"k2", ts(1), None).unwrap();
    assert_eq!(
        m.bytes(),
        3 + 5 + 2 * VERSION_OVERHEAD + 2 + VERSION_OVERHEAD
    );
}

#[test]
fn keys_that_are_remembered_count_once_more() {
    let (mut plain, mut watched) = (Memtable::new(), Memtable::new());
    watched.watch();
    for i in 0..20u8 {
        for m in [&mut plain, &mut watched] {
            m.apply(&[i % 15; 10], ts(u64::from(i) + 1), Some(b"v"))
                .unwrap();
        }
    }
    // Each of the twenty with its timestamp, in a place that grows by doubling.
    let more = watched.bytes() - plain.bytes();
    assert!((20 * 34..20 * 100).contains(&more), "{more}");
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

#[test]
fn first_delete_from_passes_over_updates() {
    let mut m = Memtable::new();
    for (t, v) in [
        (10, Some(&b"v"[..])),
        (20, None),
        (30, Some(b"w")),
        (40, None),
    ] {
        m.apply(b"k", ts(t), v).unwrap();
    }
    assert_eq!(m.first_delete_from(b"k", ts(10)), Some(ts(20)));
    assert_eq!(m.first_delete_from(b"k", ts(20)), Some(ts(20)));
    assert_eq!(m.first_delete_from(b"k", ts(21)), Some(ts(40)));
    assert_eq!(m.first_delete_from(b"k", ts(41)), None);
    assert_eq!(m.first_delete_from(b"x", ts(0)), None);
}

#[test]
fn first_after_names_the_first_unseen_change() {
    let mut m = Memtable::new();
    for t in [10, 20, 30] {
        m.apply(b"k", ts(t), Some(b"v")).unwrap();
    }
    assert_eq!(m.first_after(b"k", ts(5)), Some(ts(10)));
    assert_eq!(m.first_after(b"k", ts(10)), Some(ts(20)));
    assert_eq!(m.first_after(b"k", ts(25)), Some(ts(30)));
    assert_eq!(m.first_after(b"k", ts(30)), None);
    assert_eq!(m.first_after(b"x", ts(0)), None);
}

#[test]
fn marks_cut_a_range_into_like_numbers_of_keys() {
    // In order, and scattered.
    for step in [1u32, 7_919] {
        let mut m = Memtable::new();
        let n = 64 * KEYS_PER_MARK as u32;
        for i in 0..n {
            let k = (i.wrapping_mul(step) % n).to_be_bytes();
            m.apply(&k, ts(1), Some(b"v")).unwrap();
            // A second version is no new key.
            m.apply(&k, ts(2), Some(b"w")).unwrap();
        }
        assert_eq!(m.marks(Unbounded, Unbounded).count(), 64);
        let (versions, marks) = (2 * n as usize, 64);
        let held = versions * (VERSION_OVERHEAD + 1) + 4 * n as usize;
        assert_eq!(m.bytes(), held + marks * (VERSION_OVERHEAD + 4));
        let half = (n / 2).to_be_bytes();
        let upper: Vec<_> = m.marks(Excluded(&half[..]), Unbounded).collect();
        assert!((20..=44).contains(&upper.len()), "{}", upper.len());
        assert!(upper.iter().all(|k| **k > half[..]));
        assert_eq!(m.marks(Included(&half[..]), Excluded(&half[..])).count(), 0);
        let keys: Vec<_> = m.marks(Unbounded, Unbounded).collect();
        for (n, long) in [(39, false), (40, true)] {
            let (from, to) = (Included(keys[10]), Excluded(keys[10 + n]));
            assert_eq!(m.is_long(from, to), long, "{n}");
        }
    }
}

/// Commits of sorted writes leave what applying each alone does, whether their keys lie side by
/// side, are new, or both.
#[test]
fn sorted_writes_do_what_each_alone_does() {
    let mut rng = pscale_sim::Entropy::new(7);
    let mut walked = 0;
    for round in 0..200 {
        let (mut all, mut each) = (Memtable::new(), Memtable::new());
        for t in 1..20 {
            let (from, step) = (rng.below(200), 1 + rng.below(3) * rng.below(2));
            let mut writes: Vec<Write> = Vec::new();
            for k in (0..rng.below(80)).map(|i| from + i * step) {
                if rng.below(12) > 0 {
                    let value = (rng.below(3) > 0).then(|| k.to_string().into_bytes().into());
                    writes.push((Box::from(&k.to_be_bytes()[..]), value));
                }
            }
            walked += writes.len();
            for (key, value) in &writes {
                each.apply(key, ts(t), value.as_deref()).unwrap();
            }
            all.apply_sorted(ts(t), writes).unwrap();
        }
        assert!(all.iter().eq(each.iter()), "round {round}");
        let sums = |m: &Memtable| (m.bytes(), m.versions(), m.newest(), m.oldest());
        assert_eq!(sums(&all), sums(&each));
    }
    assert!(walked > 100_000);
}

#[test]
fn sorted_writes_out_of_order_are_refused() {
    let mut m = Memtable::new();
    let writes = || (0..20u8).map(|k| (Box::from([k]), None));
    m.apply(&[9], ts(5), None).unwrap();
    assert!(m.apply_sorted(ts(5), writes()).is_err());
    assert!(m.apply_sorted(ts(4), writes().skip(9)).is_err());
    assert_eq!(m.oldest(), Some(ts(5)), "nothing of it was applied");
    assert_eq!(
        m.apply_sorted(Timestamp::MAX, writes()),
        Err(ApplyError::ReservedTimestamp)
    );
    assert_eq!(m.apply_sorted(ts(6), writes()), Ok(()));
    assert_eq!(m.first_after(&[9], ts(5)), Some(ts(6)));
    assert_eq!(m.first_after(&[9], ts(6)), None);
}

/// In a range longer than the keys noted last too, however many commits ago the reader began.
#[test]
fn a_long_range_is_known_to_have_changed() {
    let mut rng = pscale_sim::Entropy::new(7);
    let key = |i: u64| Box::<[u8]>::from(i.to_be_bytes());
    let mut m = Memtable::new();
    let writes = |from, n| (from..from + n).map(|i| (key(i), Some(Box::from([1]))));
    m.apply_sorted(ts(1), writes(0, 20_000)).unwrap();
    let mut newest = vec![1; 20_000];
    let (mut said, mut written, held) = ([0; 2], 0, m.bytes());
    for t in 2..600 {
        if t == 50 {
            m.watch();
        }
        let n = 1 + rng.below(40);
        let from = rng.below(20_000 - n);
        m.apply_sorted(ts(t), writes(from, n)).unwrap();
        written += n as usize;
        newest[from as usize..(from + n) as usize].fill(t);
        for _ in 0..4 {
            let back = [4, 300][rng.below(2) as usize];
            let since = t - rng.below(t.min(back));
            let from = rng.below(20_000);
            let to = from + rng.below(20_001 - from);
            let range = &newest[from as usize..to as usize];
            let is = range.iter().any(|at| *at > since);
            let (a, b) = (key(from), key(to));
            let got = m.changed(Bound::Included(&a), Bound::Excluded(&b), ts(since));
            assert_eq!(got, is, "{from}..{to} since {since} at {t}");
            said[usize::from(got)] += 1;
        }
    }
    assert!(said.iter().all(|n| *n > 300), "{said:?}");
    // The last 4,096 keys lie beside the versions, 24 bytes each and the key.
    let noted = m.bytes() - held - written * (VERSION_OVERHEAD + 1);
    assert_eq!(noted, 4_096 * (24 + 8));
}
