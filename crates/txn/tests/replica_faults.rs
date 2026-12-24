//! The replica's failure outcomes, scripted on three hand-driven txlog nodes (AC-18): a record
//! the node refuses, a lost lease, a window dropped under backpressure, a record that fails to
//! replay and a revoked key.

mod three;

use three::*;

/// The database of every key.
const DB: u64 = 10;

#[test]
fn a_window_that_fills_on_submit_is_proposed_and_acknowledged() {
    // Every record fills its window, so the node proposes it inside the commit call, before
    // the replica knows which window the record went to.
    let mut t = Three::with_window(1);
    let l = t.serving(&[0, 1, 2]);
    let id = t.commit(l, &key(0), 5).unwrap();
    assert!(
        t.hosts[l].sync,
        "the flush the commit started reached the runtime"
    );
    t.tick(&[]);
    assert_eq!(t.reps[l].take_acked().collect::<Vec<_>>(), vec![id]);
}

#[test]
fn a_record_the_node_refuses_fails_alone_with_40001() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let first = t.commit(l, &key(0), 1).unwrap();
    // No key for this database: the node refuses the record.
    let mut other = key(1);
    other[..8].copy_from_slice(&(DB + 1).to_be_bytes());
    assert_eq!(t.commit(l, &other, 2), Err(TxnError::SerializationFailure));
    assert!(t.reps[l].engine().is_some(), "the engine goes on");
    assert!(t.reps[l].take_unknown().is_empty());
    // The record before it in the window stands and commits.
    let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
    n.close_windows(&mut t.reps[l].host(h));
    t.tick(&[]);
    assert_eq!(t.reps[l].take_acked().collect::<Vec<_>>(), vec![first]);
    let e = t.reps[l].engine().unwrap();
    let id = e.begin(BeginOptions::new(Isolation::Serializable));
    let v = e.read(id, &key(0)).unwrap().done().expect("no wait");
    assert_eq!(v.has(), Some(Some(&[1u8][..])));
}

#[test]
fn a_leader_without_its_lease_serves_nothing() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    for j in (0..3).filter(|&j| j != l) {
        t.cut.insert((l as NodeId + 1, j as NodeId + 1));
        t.cut.insert((j as NodeId + 1, l as NodeId + 1));
    }
    // Still leader in its own view, but the followers stopped answering: the lease lapses
    // before check-quorum deposes it, and with it the engine.
    let mut seen_lapse = false;
    for _ in 0..1_000 {
        t.tick(&[l]);
        if t.nodes[l].raft(G).unwrap().role() != Role::Leader {
            break;
        }
        if t.reps[l].engine().is_none() {
            seen_lapse = true;
            break;
        }
    }
    assert!(seen_lapse, "a leader past its lease handed out the engine");
    assert_eq!(t.nodes[l].raft(G).unwrap().role(), Role::Leader);
}

#[test]
fn a_window_dropped_under_backpressure_fails_its_commits_with_53000() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    // Followers stop answering, so nothing commits and the uncommitted bound is reached.
    for j in (0..3).filter(|&j| j != l) {
        t.cut.insert((j as NodeId + 1, l as NodeId + 1));
    }
    let mut failed = Vec::new();
    for v in 0..=255u8 {
        let big = vec![v; 1 << 20];
        let e = t.reps[l].engine().expect("serving");
        let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
        assert_eq!(e.write(id, &key(v), Some(&big), false), Ok(Step::Done(())));
        let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
        t.reps[l].commit(id, n, h).unwrap();
        n.close_windows(&mut t.reps[l].host(h));
        t.feed(l);
        failed = t.reps[l].take_failed();
        if !failed.is_empty() {
            assert_eq!(failed, vec![(id, TxnError::LogBackpressure)]);
            break;
        }
    }
    assert!(!failed.is_empty(), "the bound was never reached");
    assert_eq!(TxnError::LogBackpressure.sqlstate(), "53000");
    assert!(t.reps[l].engine().is_some(), "the engine goes on");
}

#[test]
fn a_follower_commits_nothing_and_a_record_that_fails_to_replay_is_a_fault() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let f = (l + 1) % 3;
    let id = t.reps[l]
        .engine()
        .unwrap()
        .begin(BeginOptions::new(Isolation::ReadCommitted));
    let (n, h) = (&mut t.nodes[f], &mut t.hosts[f]);
    assert_eq!(t.reps[f].commit(id, n, h), Err(TxnError::NoSuchTxn));
    let applied = |group, data: &'static [u8]| Applied {
        group,
        term: 1,
        index: 1,
        ordinal: 0,
        db: DB,
        data,
    };
    let mut h = t.reps[f].host(&mut t.hosts[f]);
    h.apply(applied(G + 1, b"another group's record is not ours"));
    h.apply(applied(G, b"\x01"));
    h.apply(applied(G, b"\x02"));
    assert_eq!(
        t.reps[f].take_fault(),
        Some(RecordError::Malformed),
        "the first fault"
    );
    assert_eq!(t.reps[f].take_fault(), None);
}

#[test]
fn a_leader_whose_record_fails_to_replay_never_serves_again() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let bad = Applied {
        group: G,
        term: 1,
        index: 1,
        ordinal: 0,
        db: DB,
        data: b"\x01",
    };
    t.reps[l].host(&mut t.hosts[l]).apply(bad);
    assert!(t.reps[l].take_fault().is_some());
    assert!(t.reps[l].engine().is_none(), "the fault is sticky");
    t.tick(&[0, 1, 2]);
    assert!(t.reps[l].engine().is_none());
}

#[test]
fn a_follower_whose_key_is_revoked_parks_the_database_and_the_group_goes_on() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let f = (l + 1) % 3;
    t.nodes[f].ciphers_mut().revoke(DB);
    let id = t.write(l, 3);
    t.tick(&[]);
    assert_eq!(t.reps[l].take_acked().collect::<Vec<_>>(), vec![id]);
    assert!(
        t.reps[l].parked().is_empty(),
        "the leader applied its plaintext"
    );
    // The follower hears of the commit with the leader's next tick.
    t.tick(&[l]);
    assert_eq!(t.reps[f].parked(), &BTreeSet::from([DB]));
    assert!(t.reps[f].memory().latest(&key(0)).is_none(), "skipped");
    assert_eq!(t.hosts[f].parked.len(), 1, "forwarded to the runtime");
    // Another group's report is not this replica's.
    let o = (l + 2) % 3;
    t.reps[o].host(&mut t.hosts[o]).parked(G + 1, 1, DB);
    assert!(t.reps[o].parked().is_empty());
}
