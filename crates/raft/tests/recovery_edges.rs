//! Recovery edge paths: refusals once promised, failed adoptions, repeated installs and
//! abandoned recoveries.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{
    Base, Body, ConfigRecord, Message, ProposeError, ReadError, RecoveryPhase, Role,
};

fn msg(from: u64, to: u64, body: Body) -> Message {
    Message {
        from,
        to,
        term: 0,
        epoch: 0,
        body,
    }
}

#[test]
fn a_leader_and_followers_that_hear_it_are_not_willing_and_ignore_a_promise() {
    let mut c = Cluster::new(3, 4, Faults::none());
    let l = c.elect();
    c.quiesce();
    let f = (1..=3).find(|&n| n != l).unwrap();
    let willing = |c: &mut Cluster, n: u64, epoch| {
        let state = |c: &Cluster| (c.raft(n).promised(), c.raft(n).epoch(), c.raft(n).term());
        let before = state(c);
        c.raft_mut(n).step(msg(100, n, Body::Ask { epoch }));
        assert_eq!(state(c), before, "an ask changes nothing");
        let rd = c.raft_mut(n).ready();
        let yes = rd
            .messages
            .iter()
            .any(|m| m.to == 100 && m.body == Body::Willing { epoch });
        c.raft_mut(n).recycle(rd);
        yes
    };
    for n in [l, f] {
        assert!(!willing(&mut c, n, 0), "node {n}");
        c.raft_mut(n).step(msg(100, n, Body::Promise { epoch: 1 }));
        assert_eq!(c.raft(n).promised(), 0, "node {n} promised");
    }
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(!c.raft(l).without_leader());
    assert!(!c.raft(f).without_leader());
    // Cut off from the leader for an election timeout, the follower is, and takes the promise.
    c.cut.insert((l, f));
    c.cut.insert((f, l));
    let alone = |c: &mut Cluster| {
        for _ in 0..common::default_cfg(f).election_ticks {
            c.raft_mut(f).tick();
        }
    };
    alone(&mut c);
    assert!(c.raft(f).without_leader());
    assert!(willing(&mut c, f, 0));
    c.raft_mut(f).step(msg(100, f, Body::Promise { epoch: 1 }));
    assert_eq!(c.raft(f).promised(), 1);
    // One that is in a later epoch than the asker's record says nothing.
    let install = Body::Install {
        epoch: 1,
        voters: vec![1, 2, 3],
        leader: l,
        term: 9,
    };
    c.raft_mut(f).step(msg(100, f, install));
    alone(&mut c);
    assert!(!willing(&mut c, f, 0));
    assert!(willing(&mut c, f, 1));
}

#[test]
fn a_promised_voter_refuses_client_work() {
    let mut c = Cluster::with_cfg(3, 4, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    c.raft_mut(l).step(msg(100, l, Body::Promise { epoch: 1 }));
    // The stepped-down leader refuses, naming no leader.
    assert!(matches!(
        c.raft_mut(l).propose(Bytes::from_static(b"x")),
        Err(ProposeError::NotLeader(_))
    ));
    assert!(matches!(
        c.raft_mut(l).read_index(1),
        Err(ReadError::NotLeader(_))
    ));
    // An older promise, or one for the current epoch, is ignored.
    let before = c.raft(l).promised();
    c.raft_mut(l).step(msg(101, l, Body::Promise { epoch: 0 }));
    assert_eq!(c.raft(l).promised(), before);
}

#[cfg(feature = "mutants")]
#[test]
fn without_the_promise_fence_a_promised_leader_keeps_leading() {
    fn cfg(id: u64) -> pscale_raft::Config {
        let mut c = common::no_check_quorum(id);
        c.rules.promise_fences = false;
        c
    }
    let mut c = Cluster::with_cfg(3, 5, Faults::none(), cfg);
    let l = c.elect();
    c.raft_mut(l).step(msg(100, l, Body::Promise { epoch: 1 }));
    assert_eq!(
        c.raft(l).role(),
        Role::Leader,
        "the model's first finding, unfixed"
    );
    assert!(c.raft_mut(l).propose(Bytes::from_static(b"x")).is_ok());
}

#[test]
fn adoption_refusals_and_repeated_installs() {
    let mut c = Cluster::with_cfg(3, 6, Faults::none(), common::no_check_quorum);
    let l = c.elect();
    c.raft_mut(l).propose(Bytes::from_static(b"a")).unwrap();
    c.quiesce();
    c.tick_all(1);
    let s = (1..=3).find(|&n| n != l).unwrap();
    // Not promised: adopt, adopt-from and install are ignored.
    c.raft_mut(s).step(msg(
        100,
        s,
        Body::Install {
            epoch: 1,
            voters: vec![s],
            leader: s,
            term: 9,
        },
    ));
    assert_eq!(c.raft(s).epoch(), 0);
    c.raft_mut(s).step(msg(100, s, Body::Promise { epoch: 1 }));
    c.quiesce();
    // A chosen log this voter does not hold: it says so.
    c.raft_mut(s).step(msg(
        100,
        s,
        Body::AdoptFrom {
            epoch: 1,
            last_term: 99,
            last_index: 99,
            targets: vec![(s, 0)],
            recoverer: 100,
        },
    ));
    c.raft_mut(s).step(msg(
        100,
        s,
        Body::Adopt {
            epoch: 1,
            prev_index: 50,
            prev_term: 7,
            entries: Vec::new(),
            last_index: 50,
            recoverer: 100,
            base: None,
        },
    ));
    let rd = c.raft_mut(s).ready();
    let fails = rd
        .messages
        .iter()
        .filter(|m| matches!(m.body, Body::AdoptFailed { .. }))
        .count();
    assert_eq!(fails, 2);
    // Purged past what a target holds: it is told where this log begins, to begin there too.
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    c.raft_mut(s).purge(last);
    c.raft_mut(s).step(msg(
        100,
        s,
        Body::AdoptFrom {
            epoch: 1,
            last_term: lt,
            last_index: last,
            targets: vec![(42, 0)],
            recoverer: 100,
        },
    ));
    let rd = c.raft_mut(s).ready();
    let adopt = Body::Adopt {
        epoch: 1,
        prev_index: last,
        prev_term: lt,
        entries: Vec::new(),
        last_index: last,
        recoverer: 100,
        base: Some(Base {
            index: last,
            term: lt,
            membership: c.raft(s).membership().clone(),
            conf_index: 0,
        }),
    };
    assert_eq!(rd.messages.len(), 1);
    assert_eq!((rd.messages[0].to, &rd.messages[0].body), (42, &adopt));
    c.raft_mut(s).recycle(rd);
    // Install, then the same install again: acknowledged, nothing changes.
    let install = Body::Install {
        epoch: 1,
        voters: vec![s],
        leader: s,
        term: 9,
    };
    c.raft_mut(s).step(msg(100, s, install.clone()));
    assert_eq!(c.raft(s).epoch(), 1);
    assert_eq!(c.raft(s).role(), Role::Leader);
    let first = c.raft_mut(s).ready();
    assert!(
        first
            .persisted_messages
            .iter()
            .any(|m| matches!(m.body, Body::Installed { epoch: 1 }))
    );
    c.raft_mut(s).recycle(first);
    c.raft_mut(s).step(msg(100, s, install));
    let rd = c.raft_mut(s).ready();
    assert!(
        rd.persisted_messages
            .iter()
            .any(|m| matches!(m.body, Body::Installed { epoch: 1 }))
    );
    // It writes and reads nothing for exactly one lease from the install (lease_ticks of 15).
    // The ready above was taken by hand: its no-op is durable, so the read waits on the lease
    // alone.
    let last = c.raft(s).last_index();
    let lt = c.raft(s).term_at(last).unwrap();
    c.raft_mut(s).persisted(lt, last);
    c.raft_mut(s).read_index(77).unwrap();
    let served = |c: &mut Cluster| {
        c.quiesce();
        c.reads.contains(&(s, 77))
    };
    for t in 0..15 {
        assert!(!served(&mut c), "read served at tick {t}");
        assert_eq!(
            c.raft_mut(s).propose(Bytes::from_static(b"w")),
            Err(ProposeError::Starting),
            "tick {t}"
        );
        c.raft_mut(s).tick();
    }
    assert!(
        served(&mut c),
        "the held read is served the tick the lease ends"
    );
    assert!(c.raft_mut(s).propose(Bytes::from_static(b"w")).is_ok());
    // A recovery-bound message to a voter is ignored by `step`.
    c.raft_mut(s)
        .step(msg(100, s, Body::Installed { epoch: 1 }));
}

fn recorder() -> ConfigRecord {
    ConfigRecord {
        voters: (1..=6).collect(),
        ..ConfigRecord::default()
    }
}

#[test]
fn a_recoverer_abandons_on_a_lost_cas_or_a_failed_chosen_log() {
    let mut r = common::claimed(100, recorder(), 2, 3);
    assert_eq!(r.epoch(), 1);
    let promises = r.take_messages();
    assert_eq!(promises.len(), 6);
    for s in 1..=3u64 {
        r.step(Message {
            from: s,
            to: 100,
            term: 1,
            epoch: 0,
            body: Body::Report {
                epoch: 1,
                last_term: 1,
                last_index: s,
                commit: 0,
            },
        });
    }
    // Waits for more survivors, then chooses; resends promises to the silent ones meanwhile.
    for _ in 0..3 {
        r.tick();
    }
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    assert_eq!(r.survivors(), &BTreeSet::from([1, 2, 3]));
    // The chosen log's holder (3, the longest) cannot adopt: abandoned.
    r.step(Message {
        from: 3,
        to: 100,
        term: 0,
        epoch: 0,
        body: Body::AdoptFailed { epoch: 1 },
    });
    assert_eq!(r.phase(), RecoveryPhase::Abandoned);

    // A recovery whose CAS loses.
    let mut r = common::claimed(100, recorder(), 0, 3);
    for s in 1..=6u64 {
        r.step(Message {
            from: s,
            to: 100,
            term: 1,
            epoch: 0,
            body: Body::Report {
                epoch: 1,
                last_term: 1,
                last_index: 1,
                commit: 1,
            },
        });
    }
    for s in 1..=6u64 {
        r.step(Message {
            from: s,
            to: 100,
            term: 0,
            epoch: 0,
            body: Body::Adopted {
                epoch: 1,
                last_index: 1,
            },
        });
    }
    assert_eq!(r.phase(), RecoveryPhase::Cas);
    assert!(r.take_cas().is_some());
    r.cas_done(false);
    assert_eq!(r.phase(), RecoveryPhase::Abandoned);
    r.cas_done(true);
    assert_eq!(
        r.phase(),
        RecoveryPhase::Abandoned,
        "a late answer changes nothing"
    );
    r.tick();
}

#[test]
fn a_recoverer_resends_installs_until_every_survivor_answers() {
    let mut r = common::claimed(100, recorder(), 0, 2);
    for s in 1..=3u64 {
        r.step(Message {
            from: s,
            to: 100,
            term: 1,
            epoch: 0,
            body: Body::Report {
                epoch: 1,
                last_term: 1,
                last_index: 1,
                commit: 1,
            },
        });
    }
    r.tick();
    for s in 1..=3u64 {
        r.step(Message {
            from: s,
            to: 100,
            term: 0,
            epoch: 0,
            body: Body::Adopted {
                epoch: 1,
                last_index: 1,
            },
        });
    }
    r.take_cas().unwrap();
    r.cas_done(true);
    assert_eq!(r.phase(), RecoveryPhase::Installing);
    r.take_messages();
    r.step(Message {
        from: 1,
        to: 100,
        term: 0,
        epoch: 0,
        body: Body::Installed { epoch: 1 },
    });
    r.tick();
    r.tick();
    let again: Vec<u64> = r.take_messages().iter().map(|m| m.to).collect();
    assert_eq!(again, vec![2, 3], "resent to those that have not answered");
    for s in 2..=3 {
        r.step(Message {
            from: s,
            to: 100,
            term: 0,
            epoch: 0,
            body: Body::Installed { epoch: 1 },
        });
    }
    assert_eq!(r.phase(), RecoveryPhase::Done);
}

#[cfg(feature = "mutants")]
#[test]
fn mutant_recoverers_take_two_promises_count_the_incoming_set_and_skip_adoption() {
    let rules = pscale_raft::Rules {
        min_three: false,
        adopt_chosen: false,
        count_outgoing: false,
        ..pscale_raft::Rules::default()
    };
    let rec = ConfigRecord {
        voters: [4, 5, 6, 7].into(),
        outgoing: (1..=6).collect(),
        ..ConfigRecord::default()
    };
    let mut r = common::claim(pscale_raft::Recoverer::new_with_rules(
        100, rec, 0, 2, rules,
    ));
    assert_eq!(r.min_promises(), 2);
    let to: BTreeSet<u64> = r.take_messages().iter().map(|m| m.to).collect();
    assert_eq!(to, BTreeSet::from([4, 5, 6, 7]));
    for s in [4u64, 5] {
        r.step(Message {
            from: s,
            to: 100,
            term: 1,
            epoch: 0,
            body: Body::Report {
                epoch: 1,
                last_term: 1,
                last_index: 1,
                commit: 0,
            },
        });
    }
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Cas, "no adoption phase");
}
