use super::*;

fn ts(n: u64) -> Timestamp {
    Timestamp::from_u64(n)
}

fn ssi() -> Ssi {
    Ssi::new(1 << 20)
}

#[test]
fn write_skew_dooms_the_pivot_when_the_other_commits_first() {
    // T1 and T2 each read what the other writes: T1 -> T2 and T2 -> T1.
    let mut s = ssi();
    s.register(1, ts(10), false).unwrap();
    s.register(2, ts(10), false).unwrap();
    assert!(s.add_edge(1, 2).unwrap().is_empty());
    assert!(
        s.add_edge(2, 1).unwrap().is_empty(),
        "nobody has committed yet"
    );
    // T1 commits first: in 1 -> 2 -> 1, T3 = T1 committed first and the pivot T2 is doomed.
    assert_eq!(s.commit(1, ts(20)), vec![2]);
    assert!(s.is_doomed(2));
    assert!(!s.is_doomed(1));
}

#[test]
fn no_structure_when_the_pivot_commits_first() {
    // T0 -> T1 -> T2, T1 (the pivot) commits first, then T2: safe.
    let mut s = ssi();
    for id in 0..3 {
        s.register(id, ts(10), false).unwrap();
    }
    s.add_edge(0, 1).unwrap();
    s.add_edge(1, 2).unwrap();
    assert!(s.commit(1, ts(20)).is_empty());
    assert!(s.commit(2, ts(21)).is_empty());
    assert!(s.commit(0, ts(22)).is_empty());
}

#[test]
fn t3_first_dooms_the_uncommitted_pivot() {
    let mut s = ssi();
    for id in 0..3 {
        s.register(id, ts(10), false).unwrap();
    }
    s.add_edge(0, 1).unwrap();
    s.add_edge(1, 2).unwrap();
    assert_eq!(s.commit(2, ts(20)), vec![1]);
}

#[test]
fn an_edge_to_a_committed_t3_dooms_at_once() {
    let mut s = ssi();
    for id in 0..3 {
        s.register(id, ts(10), false).unwrap();
    }
    s.add_edge(0, 1).unwrap();
    s.commit(2, ts(20));
    assert_eq!(s.add_edge(1, 2).unwrap(), vec![1], "1 is the pivot");
    // The writer as pivot: 3 -> 4 -> 5 with 5 committed and 4 committed: victim 3.
    for id in 3..6 {
        s.register(id, ts(30), false).unwrap();
    }
    s.add_edge(4, 5).unwrap();
    s.commit(5, ts(40));
    s.commit(4, ts(41));
    assert_eq!(
        s.add_edge(3, 4).unwrap(),
        vec![3],
        "the pivot committed, so T1 is the victim"
    );
}

#[test]
fn read_only_t1_is_safe_unless_t3_committed_before_its_snapshot() {
    let mut s = ssi();
    s.register(1, ts(10), true).unwrap();
    s.register(2, ts(10), false).unwrap();
    s.register(3, ts(10), false).unwrap();
    s.add_edge(2, 3).unwrap();
    s.commit(3, ts(20));
    assert!(
        s.add_edge(1, 2).unwrap().is_empty(),
        "T3 committed after the read-only T1's snapshot"
    );

    let mut s = ssi();
    s.register(2, ts(10), false).unwrap();
    s.register(3, ts(10), false).unwrap();
    s.add_edge(2, 3).unwrap();
    s.commit(3, ts(20));
    s.register(1, ts(25), true).unwrap();
    assert_eq!(
        s.add_edge(1, 2).unwrap(),
        vec![2],
        "T3 committed before the read-only T1's snapshot"
    );
}

#[test]
fn edges_need_overlap() {
    let mut s = ssi();
    s.register(1, ts(10), false).unwrap();
    s.commit(1, ts(15));
    s.register(2, ts(20), false).unwrap();
    assert!(s.add_edge(1, 2).unwrap().is_empty());
    assert!(s.add_edge(2, 1).unwrap().is_empty());
    assert!(s.add_edge(2, 2).unwrap().is_empty());
    assert!(s.add_edge(2, 99).unwrap().is_empty(), "untracked");
    s.register(3, ts(20), false).unwrap();
    s.add_edge(2, 3).unwrap();
    assert!(
        s.add_edge(2, 3).unwrap().is_empty(),
        "a repeated edge checks nothing new"
    );
}

#[test]
fn siread_locks_cover_points_and_ranges_and_are_released() {
    let mut s = ssi();
    s.register(1, ts(10), false).unwrap();
    s.read_point(1, b"k").unwrap();
    s.read_point(1, b"k").unwrap();
    s.read_range(
        1,
        Bound::Excluded(&b"m"[..]),
        Bound::Included(&b"p"[..]),
        None,
    )
    .unwrap();
    s.read_range(1, Bound::Unbounded, Bound::Excluded(&b"b"[..]), None)
        .unwrap();
    assert!(s.readers_of(b"k", |_| true).contains(&1));
    assert!(!s.readers_of(b"m", |_| true).contains(&1));
    assert!(s.readers_of(b"p", |_| true).contains(&1));
    assert!(s.readers_of(b"a", |_| true).contains(&1));
    assert!(!s.readers_of(b"q", |_| true).contains(&1));
    s.register(2, ts(10), false).unwrap();
    s.read_range(2, Bound::Included(&b"x"[..]), Bound::Unbounded, None)
        .unwrap();
    assert!(s.readers_of(b"z", |_| true).contains(&2));
    assert!(s.bytes() > 0);
    s.abort(1);
    s.abort(2);
    assert_eq!(s.bytes(), 0);
    assert!(s.readers_of(b"k", |_| true).is_empty());
}

#[test]
fn the_budget_refuses_new_siread_locks() {
    let mut s = Ssi::new(NODE_COST + SIREAD_OVERHEAD + 1);
    s.register(1, ts(10), false).unwrap();
    s.read_point(1, b"k").unwrap();
    assert_eq!(s.read_point(1, b"j"), Err(OverBudget));
    assert_eq!(
        s.read_range(1, Bound::Unbounded, Bound::Unbounded, None),
        Err(OverBudget)
    );
}

#[test]
fn cleanup_keeps_committed_transactions_an_open_one_overlaps() {
    let mut s = ssi();
    s.register(1, ts(10), false).unwrap();
    s.register(2, ts(12), false).unwrap();
    s.note_write(1);
    s.commit(1, ts(15));
    assert_eq!(s.writer_at(ts(15)), Some(1));
    s.cleanup();
    assert!(s.is_tracked(1), "2 began before 1 committed");
    s.abort(2);
    s.cleanup();
    assert!(!s.is_tracked(1));
    assert_eq!(s.writer_at(ts(15)), None);
    assert_eq!(s.tracked(), 0);
}

#[test]
fn a_dropped_t3_still_counts_through_its_summary() {
    // 1 -> 59 with 59 committed first, then 1 commits; 59 is dropped while
    // 60 (snapshot after 59's commit) is open; a later 60 -> 1 is dangerous.
    let mut s = ssi();
    s.register(1, ts(10), false).unwrap();
    s.register(59, ts(10), false).unwrap();
    s.add_edge(1, 59).unwrap();
    s.commit(59, ts(20));
    s.register(60, ts(25), false).unwrap();
    s.note_write(1);
    s.commit(1, ts(30));
    s.cleanup();
    assert!(!s.is_tracked(59), "no open transaction overlaps 59");
    assert_eq!(
        s.add_edge(60, 1).unwrap(),
        vec![60],
        "T3 = 59 committed first; the pivot committed, so T1 goes"
    );
}

#[test]
fn nodes_and_edges_are_charged_to_the_budget() {
    let mut s = Ssi::new(2 * NODE_COST + EDGE_COST);
    s.register(1, ts(10), false).unwrap();
    s.register(2, ts(10), false).unwrap();
    assert_eq!(s.register(3, ts(10), false), Err(OverBudget));
    assert_eq!(s.add_edge(1, 2), Ok(vec![]));
    assert_eq!(s.bytes(), 2 * NODE_COST + EDGE_COST);
    assert_eq!(s.add_edge(2, 1), Err(OverBudget), "a second edge is over");
    assert_eq!(
        s.add_edge(1, 2),
        Ok(vec![]),
        "a repeated edge costs nothing"
    );
    s.abort(1);
    assert_eq!(s.bytes(), NODE_COST, "the edge went with its node");
    s.abort(2);
    assert_eq!(s.bytes(), 0);
}

#[test]
fn cleanup_stops_at_the_oldest_open_snapshot() {
    let mut s = ssi();
    s.register(1, ts(10), false).unwrap();
    s.register(2, ts(10), false).unwrap();
    s.register(3, ts(10), false).unwrap();
    s.commit(1, ts(12));
    s.register(4, ts(15), false).unwrap();
    s.commit(2, ts(20));
    s.abort(3);
    s.cleanup();
    assert!(
        !s.is_tracked(1),
        "committed before the oldest open snapshot (15)"
    );
    assert!(s.is_tracked(2), "committed after it");
}

#[test]
fn a_search_has_a_lock_on_the_rows_that_it_finds() {
    let mut s = ssi();
    let whole = (Bound::Unbounded, Bound::Unbounded);
    let sought = Sought::new(1000, 1, |row| row == b"a");
    for id in 1..=300 {
        s.register(id, ts(10), false).unwrap();
        let before = s.bytes();
        s.read_range(id, whole.0, whole.1, Some(&sought)).unwrap();
        assert!(s.bytes() - before > 1000);
    }
    let finds = |row: &[u8]| {
        let mut tests = Tests::new();
        s.readers_of(b"k", |s| tests.finds(s, row)).len()
    };
    assert_eq!(finds(b"a"), 300);
    // No more than 256 are asked, or fewer of a longer row, and the others may have found it.
    assert_eq!(finds(b"b"), 44);
    assert_eq!(finds(&[b'b'; 4 << 10]), 300 - 64);
    assert_eq!(finds(&[b'b'; 256 << 10]), 299);
    assert_eq!(finds(&[b'b'; (256 << 10) + 1]), 300);
    s.read_point(1, b"k").unwrap();
    let readers = s.readers_of(b"k", |_| false);
    assert!(readers.contains(&1) && !readers.contains(&2));
    for id in 1..=300 {
        s.abort(id);
    }
    assert_eq!(s.bytes(), 0);
}
