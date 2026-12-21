//! What a commit costs in disk syncs.

mod common;

use common::solo::{G, exchange, leader, pair, settle};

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
        assert_eq!(hb.applied.last().unwrap().3, [i]);
    }
    assert_eq!(b.disk_mut().stats().syncs - before, 10);
}
