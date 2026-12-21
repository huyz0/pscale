//! Edge paths: accessors, refusals once promised, reads before the leader's term commits,
//! failed adoptions, repeated installs and abandoned recoveries.

mod common;

use std::collections::BTreeSet;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{
    Body, ConfigRecord, Membership, Message, ProposeError, Raft, ReadError, Ready, Recoverer,
    RecoveryPhase, Role,
};
use pscale_sim::Entropy;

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
fn ready_helpers_and_accessors() {
    let r = Ready::default();
    assert!(r.is_empty());
    assert!(!r.must_persist());
    assert_eq!(r.last_entry(), None);
    let mut c = Cluster::new(3, 1, Faults::none());
    let l = c.elect();
    let raft = c.raft(l);
    assert_eq!(raft.id(), l);
    assert_eq!(raft.leader(), Some(l));
    assert_eq!(raft.epoch(), 0);
    assert_eq!(raft.stable_index(), raft.last_index());
    assert_eq!(raft.matched(l), Some(raft.stable_index()));
    assert!(raft.now() > 0);
    let rec = ConfigRecord {
        voters: [1, 2].into(),
        outgoing: [3].into(),
        ..ConfigRecord::default()
    };
    assert!(rec.membership().is_joint());
    assert!(Body::Installed { epoch: 1 }.is_for_recoverer());
    assert!(!Body::TimeoutNow.is_for_recoverer());
    let empty = Membership::default();
    assert_eq!(empty.quorum_index(|_| 3), u64::MAX);
    assert!(
        Raft::new(
            {
                let mut cfg = common::default_cfg(1);
                cfg.lease_ticks = cfg.election_ticks;
                cfg
            },
            Membership::new([1]),
            0,
            Entropy::new(1)
        )
        .is_err()
    );
}

#[test]
fn a_single_voter_commits_alone_and_serves_reads() {
    let mut r = Raft::new(
        common::default_cfg(1),
        Membership::new([1]),
        0,
        Entropy::new(3),
    )
    .unwrap();
    for _ in 0..60 {
        r.tick();
        let rd = r.ready();
        if let Some((t, i)) = rd.last_entry() {
            r.persisted(t, i);
        }
    }
    assert_eq!(r.role(), Role::Leader);
    let (t, i) = r.propose(Bytes::from_static(b"a")).unwrap();
    let rd = r.ready();
    assert!(rd.must_persist());
    r.persisted(t, i);
    assert_eq!(r.commit(), i);
    r.read_index(1).unwrap();
    let rd = r.ready();
    assert_eq!(rd.reads.len(), 1);
}

#[test]
fn reads_before_the_term_commits_wait_for_it() {
    let mut c = Cluster::new(3, 2, Faults::none());
    let l = c.elect();
    // Cut the leader off and let another win; then read on the new leader before its noop
    // commits.
    for x in 1..=3 {
        if x != l {
            c.cut.insert((l, x));
            c.cut.insert((x, l));
        }
    }
    let other = (1..=3).find(|&n| n != l).unwrap();
    let term = c.raft(other).term();
    c.raft_mut(other).step(Message {
        from: other,
        to: other,
        term,
        epoch: 0,
        body: Body::TimeoutNow,
    });
    // Deliver the votes but keep the noop's acknowledgements back: no write becomes durable.
    for _ in 0..20 {
        c.flush_ready();
        c.durable(other);
        let third = (1..=3).find(|&n| n != l && n != other).unwrap();
        c.durable(third);
        while !c.net.is_empty() {
            let m = c.net[0].clone();
            c.deliver(0);
            if c.raft(other).role() == Role::Leader && matches!(m.body, Body::VoteResp { .. }) {
                break;
            }
        }
        if c.raft(other).role() == Role::Leader {
            break;
        }
    }
    assert_eq!(c.raft(other).role(), Role::Leader);
    if c.raft(other).commit() < c.raft(other).last_index() {
        c.raft_mut(other).read_index(5).unwrap();
        c.flush_ready();
        assert!(!c.reads.contains(&(other, 5)));
    }
    c.quiesce();
    c.tick_all(3);
    // Either way the read is served once the term's entry commits.
    c.raft_mut(other).read_index(6).unwrap();
    c.quiesce();
    assert!(c.reads.contains(&(other, 6)));
}

#[test]
fn a_leader_and_followers_that_hear_it_ignore_a_promise() {
    let mut c = Cluster::new(3, 4, Faults::none());
    let l = c.elect();
    let f = (1..=3).find(|&n| n != l).unwrap();
    for n in [l, f] {
        c.raft_mut(n).step(msg(100, n, Body::Promise { epoch: 1 }));
        assert_eq!(c.raft(n).promised(), 0, "node {n} promised");
    }
    assert_eq!(c.raft(l).role(), Role::Leader);
    assert!(!c.raft(l).without_leader());
    assert!(!c.raft(f).without_leader());
    // Cut off from the leader for an election timeout, the follower takes the promise.
    c.cut.insert((l, f));
    c.cut.insert((f, l));
    for _ in 0..common::default_cfg(f).election_ticks {
        c.raft_mut(f).tick();
    }
    assert!(c.raft(f).without_leader());
    c.raft_mut(f).step(msg(100, f, Body::Promise { epoch: 1 }));
    assert_eq!(c.raft(f).promised(), 1);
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
        },
    ));
    let rd = c.raft_mut(s).ready();
    let fails = rd
        .messages
        .iter()
        .filter(|m| matches!(m.body, Body::AdoptFailed { .. }))
        .count();
    assert_eq!(fails, 2);
    // A target behind this voter's purge point is skipped.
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
    assert!(c.raft_mut(s).ready().messages.is_empty());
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
    c.raft_mut(s).step(msg(100, s, install));
    let rd = c.raft_mut(s).ready();
    assert!(
        rd.persisted_messages
            .iter()
            .any(|m| matches!(m.body, Body::Installed { epoch: 1 }))
    );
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
    let mut r = Recoverer::new(100, recorder(), 2, 3);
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
    let mut r = Recoverer::new(100, recorder(), 0, 3);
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
    let mut r = Recoverer::new(100, recorder(), 0, 2);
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
    let mut r = Recoverer::new_with_rules(100, rec, 0, 2, rules);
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
