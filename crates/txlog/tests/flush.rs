//! What a commit costs in disk syncs, and what one flush group may hold.

mod common;

use common::solo::{G, exchange, leader, pair, settle};
use pscale_txlog::Settings;

#[test]
fn one_commit_costs_one_flush_and_an_idle_leader_none() {
    let (mut n, mut h) = leader();
    let before = n.disk_mut().stats();
    for i in 0..10u8 {
        n.submit(&mut h, G, 10, &[i]).unwrap();
        n.close_windows(&mut h);
        settle(&mut n, &mut h);
        assert_eq!(h.applied.last().unwrap().3, [i], "applied at once");
    }
    let after = n.disk_mut().stats();
    assert_eq!(
        after.syncs - before.syncs,
        10,
        "no flush for a commit index"
    );
    for _ in 0..500 {
        n.tick(&mut h);
        settle(&mut n, &mut h);
    }
    assert_eq!(n.disk_mut().stats(), after);
}

#[test]
fn a_follower_syncs_once_per_commit_too() {
    let (mut a, mut ha, mut b, mut hb) = pair();
    exchange(&mut a, &mut ha, &mut b, &mut hb);
    let before = b.disk_mut().stats().syncs;
    for i in 0..10u8 {
        a.submit(&mut ha, G, 10, &[i]).unwrap();
        a.close_windows(&mut ha);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        // The leader says at its next tick what is committed.
        a.tick(&mut ha);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        assert_eq!(hb.applied.last().unwrap().3, [i]);
    }
    assert_eq!(b.disk_mut().stats().syncs - before, 10);
}

#[test]
fn a_record_past_the_window_bound_takes_no_other_with_it() {
    let (mut n, mut h) = leader();
    let (small, _) = n.submit(&mut h, G, 10, b"small").unwrap();
    // Larger than the uncommitted log may be: Raft refuses it.
    let huge = vec![1u8; Settings::default().raft.max_uncommitted_bytes];
    let (w, ordinal) = n.submit(&mut h, G, 10, &huge).unwrap();
    assert_eq!((w, ordinal), (small + 1, 0), "a window of its own");
    assert_eq!(h.dropped.len(), 1);
    assert_eq!(h.dropped[0].0, w);
    settle(&mut n, &mut h);
    assert_eq!(h.applied.len(), 1, "the small one commits");
}
