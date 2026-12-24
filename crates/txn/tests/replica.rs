//! The replica's leadership rules, scripted on three hand-driven txlog nodes (AC-18): a new
//! leader begins nothing before it applied the commits its predecessor acknowledged, and a
//! leader that loses its term ends its transactions, reporting the logged ones as unknown.

mod three;

use three::*;

/// The database of every key.
const DB: u64 = 10;

#[test]
fn a_new_leader_serves_only_after_applying_its_predecessors_acknowledged_commits() {
    let mut t = Three::new();
    let a = t.serving(&[0, 1, 2]);
    let others: Vec<usize> = (0..3).filter(|&i| i != a).collect();
    let id = t.write(a, 1);
    // The followers append the entry and answer; the leader commits and acknowledges it, but
    // dies before any follower hears the new commit index.
    let (n, h) = (&mut t.nodes[a], &mut t.hosts[a]);
    while std::mem::take(&mut h.sync) {
        n.synced(&mut t.reps[a].host(h)).unwrap();
    }
    let appends = std::mem::take(&mut h.sent);
    for (to, batch) in appends {
        let j = (to - 1) as usize;
        t.nodes[j].receive(&mut t.reps[j].host(&mut t.hosts[j]), batch);
        t.feed(j);
        for (back, batch) in std::mem::take(&mut t.hosts[j].sent) {
            assert_eq!(back as usize, a + 1);
            t.nodes[a].receive(&mut t.reps[a].host(&mut t.hosts[a]), batch);
        }
    }
    t.feed(a);
    assert_eq!(
        t.reps[a].take_acked().collect::<Vec<_>>(),
        vec![id],
        "acknowledged on the old leader"
    );
    for &j in &others {
        t.cut.insert((a as NodeId + 1, j as NodeId + 1));
        t.cut.insert((j as NodeId + 1, a as NodeId + 1));
        assert!(
            t.reps[j].memory().latest(&key(0)).is_none(),
            "not applied yet"
        );
    }
    // The moment the new leader first serves, its snapshot holds the acknowledged write.
    t.probe = Some(Vec::new());
    let b = t.serving(&others);
    let first: Vec<_> = t
        .probe
        .take()
        .unwrap()
        .into_iter()
        .filter(|(j, _)| others.contains(j))
        .collect();
    assert_eq!(first, vec![(b, Some(vec![1u8]))]);
}

#[test]
fn a_leader_that_loses_its_term_reports_its_logged_commits_unknown() {
    let mut t = Three::new();
    let a = t.serving(&[0, 1, 2]);
    let others: Vec<usize> = (0..3).filter(|&i| i != a).collect();
    // An open transaction holding a row, and a commit cut off from every follower.
    let e = t.reps[a].engine().unwrap();
    let open = e.begin(BeginOptions::new(Isolation::Serializable));
    assert_eq!(
        e.write(open, &key(1), Some(&[9]), false),
        Ok(Step::Done(()))
    );
    for &j in &others {
        t.cut.insert((a as NodeId + 1, j as NodeId + 1));
        t.cut.insert((j as NodeId + 1, a as NodeId + 1));
    }
    let id = t.write(a, 2);
    let b = t.serving(&others);
    let id2 = t.write(b, 3);
    t.tick(&others);
    assert_eq!(t.reps[b].take_acked().collect::<Vec<_>>(), vec![id2]);
    // The old leader hears the new term and steps down.
    t.cut.clear();
    for _ in 0..50 {
        t.tick(&[0, 1, 2]);
    }
    assert_ne!(t.nodes[a].raft(G).unwrap().role(), Role::Leader);
    assert_eq!(
        t.reps[a].take_unknown(),
        vec![id],
        "the logged commit's outcome is unknown"
    );
    assert!(t.reps[a].take_acked().next().is_none());
    assert!(t.reps[a].engine().is_none());
    // Its entry was overwritten: every voter holds the new leader's write, none the old one.
    for i in 0..3 {
        assert_eq!(
            t.reps[i].memory().latest(&key(0)).unwrap().value,
            Some(&[3u8][..])
        );
        assert!(t.reps[i].memory().latest(&key(1)).is_none());
    }
    let _ = open;
}

#[test]
fn a_commit_in_the_open_window_of_a_deposed_leader_fails_for_certain() {
    let mut t = Three::new();
    let a = t.serving(&[0, 1, 2]);
    let others: Vec<usize> = (0..3).filter(|&i| i != a).collect();
    for &j in &others {
        t.cut.insert((a as NodeId + 1, j as NodeId + 1));
        t.cut.insert((j as NodeId + 1, a as NodeId + 1));
    }
    // Committed into the window, which never closes before the leader is deposed.
    let id = t.commit(a, &key(0), 1).unwrap();
    let b = t.serving(&others);
    t.write(b, 2);
    t.tick(&others);
    t.cut.clear();
    for _ in 0..50 {
        t.tick(&[0, 1, 2]);
    }
    assert_ne!(t.nodes[a].raft(G).unwrap().role(), Role::Leader);
    assert_eq!(
        t.reps[a].take_failed(),
        vec![(id, TxnError::SerializationFailure)]
    );
    assert!(t.reps[a].take_unknown().is_empty());
    for i in 0..3 {
        assert_eq!(
            t.reps[i].memory().latest(&key(0)).unwrap().value,
            Some(&[2u8][..])
        );
    }
}

#[test]
fn commits_in_successive_windows_are_each_acknowledged_and_the_clock_moves() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let mut ids = Vec::new();
    let mut ts = Vec::new();
    for v in 0..3u8 {
        let e = t.reps[l].engine().unwrap();
        let id = e.begin(BeginOptions::new(Isolation::Serializable));
        assert_eq!(e.write(id, &key(v), Some(&[v]), false), Ok(Step::Done(())));
        let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
        let Commit::Pending(at) = t.reps[l].commit(id, n, h).unwrap() else {
            panic!("a write commits through the log");
        };
        n.close_windows(&mut t.reps[l].host(h));
        ids.push(id);
        ts.push(at.as_u64());
        // A second of physical time between commits.
        t.now = SimTime::from_nanos(t.now.as_nanos() + 1_000_000_000);
        t.reps[l].advance(t.now);
    }
    assert!(t.reps[l].in_flight() > 0);
    t.tick(&[]);
    assert_eq!(t.reps[l].take_acked().collect::<Vec<_>>(), ids);
    assert_eq!(t.reps[l].in_flight(), 0, "every window has its outcome");
    // The HLC's physical part follows the clock: commits a second apart differ by a second.
    for w in ts.windows(2) {
        assert!(w[1] - w[0] >= 1_000_000 << 10, "{ts:?}");
    }
}

#[test]
fn the_replicas_host_forwards_what_it_does_not_handle() {
    #[derive(Default)]
    struct Seen(Vec<&'static str>);
    impl Host for Seen {
        fn send(&mut self, _: NodeId, _: Batch) {}
        fn sync(&mut self) {}
        fn reset(&mut self, _: GroupId) {}
        fn apply(&mut self, _: Applied<'_>) {}
        fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
        fn dropped(&mut self, _: GroupId, _: u64, _: Dropped) {}
        fn config(&mut self, _: ConfigRequest) {
            self.0.push("config");
        }
        fn fault(&mut self, _: GroupId, _: Index, _: SealError) {
            self.0.push("fault");
        }
        fn change_refused(&mut self, _: GroupId, _: ProposeError) {
            self.0.push("refused");
        }
        fn parked(&mut self, _: GroupId, _: Index, _: u64) {
            self.0.push("parked");
        }
    }
    let mut r = Replica::new(pscale_txn::Settings::default(), G);
    let mut seen = Seen::default();
    let mut h = r.host(&mut seen);
    h.config(ConfigRequest::Read { group: G });
    h.fault(G, 1, SealError::Malformed);
    h.change_refused(G, ProposeError::Invalid);
    h.parked(G, 1, DB);
    assert_eq!(seen.0, ["config", "fault", "refused", "parked"]);
}

#[test]
fn commits_sharing_a_window_are_acknowledged_together() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let ids = [t.commit(l, &key(0), 1), t.commit(l, &key(1), 2)].map(Result::unwrap);
    assert!(
        t.reps[l].take_acked().next().is_none(),
        "not before its window commits"
    );
    let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
    n.close_windows(&mut t.reps[l].host(h));
    t.tick(&[]);
    assert_eq!(t.reps[l].take_acked().collect::<Vec<_>>(), ids.to_vec());
    assert_eq!(t.reps[l].in_flight(), 0);
    // The others hear of it with the leader's next tick.
    t.tick(&[l]);
    for r in &t.reps {
        assert_eq!(r.memory().latest(&key(1)).unwrap().value, Some(&[2u8][..]));
    }
}

/// A record as large as a window closes the one before it, which is still to be told of when the
/// record is enlisted.
#[test]
fn a_commit_that_closes_the_window_before_it_waits_for_its_own() {
    let mut t = Three::with_window(256);
    let a = t.serving(&[0, 1, 2]);
    let first = t.commit(a, &key(0), 1).unwrap();
    let e = t.reps[a].engine().unwrap();
    let second = e.begin(BeginOptions::new(Isolation::Serializable));
    let row = e.write(second, &key(1), Some(&[2; 512]), false);
    assert_eq!(row, Ok(Step::Done(())));
    t.reps[a]
        .commit(second, &mut t.nodes[a], &mut t.hosts[a])
        .unwrap();
    assert!(t.reps[a].take_acked().next().is_none());
    t.exchange();
    assert_eq!(
        t.reps[a].take_acked().collect::<Vec<_>>(),
        vec![first, second]
    );
}
