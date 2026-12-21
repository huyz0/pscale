//! What a commit costs in disk syncs.

mod common;

use common::solo::{G, leader, settle};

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
