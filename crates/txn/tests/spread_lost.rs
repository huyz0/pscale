//! Transactions over groups that lose a part, a record or their leader around `COMMIT`.

mod groups;
mod three;

use groups::*;
use pscale_txn::{Branch, Say};
use three::*;

fn two(s: &mut Groups) -> [Branch; 2] {
    s.kept = vec![name(1)];
    [s.write(0, name(1), 1, 7), s.write(1, name(1), 1, 7)]
}

/// A part that is gone or failed before `COMMIT` is an error, never one that wrote nothing: else the
/// rest would commit without it.
#[test]
fn a_part_lost_before_the_commit_is_not_an_empty_one() {
    let lost = |lose: fn(&mut Groups, Branch)| {
        let mut s = Groups::new(2);
        let parts = two(&mut s);
        assert_eq!(s.rep(1).takes_part(&parts[1]), Ok(true));
        lose(&mut s, parts[1]);
        // Another transaction may have its id by now.
        let e = s.rep(1).engine().unwrap();
        while e.begin(BeginOptions::new(RC)) < parts[1].id {}
        s.rep(1).takes_part(&parts[1])
    };
    let gone = Err(TxnError::SerializationFailure);
    let led = lost(|s, _| {
        let l = s.leader(1).unwrap();
        s.cut(1, l);
        s.until(|s| s.leader(1).is_some_and(|n| n != l));
    });
    assert_eq!(led, gone);
    let unnamed = lost(|s, _| {
        s.kept.clear();
        s.steps(1_100);
    });
    assert_eq!(unnamed, gone);
    let failed = lost(|s, b| {
        let e = s.rep(1).engine().unwrap();
        let w = e.write(b.id, &key(2), Some(&vec![0; 2 << 20]), false);
        assert_eq!(w, Err(TxnError::RowTooLarge));
    });
    assert_eq!(failed, Err(TxnError::InFailedTransaction));
}

/// A leader that lost its term does not know whether the commit it was asked for is in the log: a
/// session that cleans up there must not end the other parts.
#[test]
fn a_deposed_leader_abandons_nothing() {
    for wait in 0..8 {
        let mut s = Groups::new(2);
        let parts = two(&mut s);
        let l = s.leader(0).unwrap();
        let me = l as NodeId + 1;
        // What it appends goes out, and no answer comes back.
        let others = (1..=3).filter(|j| *j != me);
        s.g[0].cut.extend(others.map(|j| (j, me)));
        assert_eq!(s.commit(0, &parts), Ok(true));
        s.until(|s| (0..3).any(|i| i != l && s.g[0].reps[i].engine().is_some()));
        s.steps(wait);
        assert_eq!(s.end(parts[0]), Some(End::Unknown));
        let old = &mut s.g[0].reps[l];
        old.abandon(parts[0], DB, &parts[1..]);
        assert_eq!(old.take_messages(), []);
        s.heal();
        s.steps(200);
        assert!(s.newest(0, 1).is_some(), "{wait}");
        assert_eq!(s.newest(0, 1), s.newest(1, 1), "{wait}");
    }
    // In its own term it does.
    let mut s = Groups::new(2);
    let parts = two(&mut s);
    s.rep(0).abandon(parts[0], DB, &parts[1..]);
    let said = s.rep(0).take_messages();
    assert_eq!(said.iter().map(|m| m.say).collect::<Vec<_>>(), [Say::Abort]);
}

/// The record is dropped while the commit is asked for, and the leader deposed before it goes on:
/// the client hears once.
#[test]
fn a_prepare_dropped_at_once_is_told_once() {
    let mut s = Groups::with_window(2, 130);
    let parts = two(&mut s);
    let l = s.leader(0).unwrap();
    // The window it fills also has a record of a database whose key is revoked meanwhile.
    let t = &mut s.g[0];
    let (n, h, r) = (&mut t.nodes[l], &mut t.hosts[l], &mut t.reps[l]);
    n.ciphers_mut().restore(DB + 1);
    let e = r.engine().unwrap();
    let id = e.begin(BeginOptions::new(RC));
    let other = [&(DB + 1).to_be_bytes()[..], &[1]].concat();
    e.write(id, &other, Some(&[1]), false).unwrap();
    assert!(matches!(r.commit(id, n, h), Ok(Commit::Pending(_))));
    n.ciphers_mut().revoke(DB + 1);
    assert_eq!(s.commit(0, &parts), Ok(true));
    s.cut(0, l);
    let t = &mut s.g[0];
    while t.nodes[l].raft(G).unwrap().role() == Role::Leader {
        t.tick(&[0, 1, 2]);
    }
    let failed: Vec<_> = t.reps[l].take_failed();
    let ids: Vec<_> = failed.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [id, parts[0].id]);
    assert!(t.reps[l].take_unknown().is_empty());
}
