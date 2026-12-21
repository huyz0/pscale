//! Guards: who may campaign, and which answers a recoverer counts. A learner or a promised
//! voter never starts an election; a recoverer ignores reports from outside the quorum,
//! adoptions of another log, and answers for another epoch.

mod common;

use pscale_raft::{Body, ConfigRecord, Membership, Message, Raft, Recoverer, RecoveryPhase};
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

/// Ticks `r` through many election timeouts and says whether it ever asked for a vote.
fn campaigns(r: &mut Raft) -> bool {
    for _ in 0..200 {
        r.tick();
        let rd = r.ready();
        let asked = rd
            .messages
            .iter()
            .chain(&rd.persisted_messages)
            .any(|m| matches!(m.body, Body::PreVote { .. } | Body::Vote { .. }));
        r.recycle(rd);
        if asked {
            return true;
        }
    }
    false
}

fn voter(id: u64) -> Raft {
    Raft::new(
        common::default_cfg(id),
        Membership::new([1, 2, 3]),
        0,
        Entropy::new(id),
    )
    .unwrap()
}

#[test]
fn a_lone_voter_campaigns_but_a_learner_or_a_promised_voter_never_does() {
    assert!(
        campaigns(&mut voter(1)),
        "control: a voter without a leader campaigns"
    );

    let mut m = Membership::new([1, 2, 3]);
    m.learners.insert(4);
    let mut learner = Raft::new(common::default_cfg(4), m, 0, Entropy::new(4)).unwrap();
    assert!(!campaigns(&mut learner));
    learner.step(msg(1, 4, Body::TimeoutNow));
    assert_eq!(learner.term(), 0, "a learner ignores TimeoutNow");

    let mut promised = voter(2);
    promised.step(msg(100, 2, Body::Promise { epoch: 1 }));
    assert!(!campaigns(&mut promised));
    promised.step(msg(1, 2, Body::TimeoutNow));
    assert_eq!(promised.term(), 0, "a promised voter ignores TimeoutNow");
}

fn record() -> ConfigRecord {
    ConfigRecord {
        voters: (1..=6).collect(),
        ..ConfigRecord::default()
    }
}

fn report(from: u64, epoch: u64, last_index: u64) -> Message {
    Message {
        from,
        to: 100,
        term: 1,
        epoch: 0,
        body: Body::Report {
            epoch,
            last_term: 1,
            last_index,
            commit: 0,
        },
    }
}

#[test]
fn reports_from_outside_the_quorum_or_for_another_epoch_are_not_counted() {
    let mut r = Recoverer::new(100, record(), 0, 3);
    for s in 7..=9 {
        r.step(report(s, 1, 1));
    }
    for s in 1..=3 {
        r.step(report(s, 2, 1));
    }
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Promising);
    for s in 1..=3 {
        r.step(report(s, 1, s));
    }
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
}

#[test]
fn only_adoptions_of_the_chosen_log_in_this_epoch_count() {
    let mut r = Recoverer::new(100, record(), 0, 3);
    for s in 1..=3 {
        r.step(report(s, 1, s));
    }
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    let adopted = |from, epoch, last_index| msg(from, 100, Body::Adopted { epoch, last_index });
    // Another log (the chosen one ends at 3), another epoch, a node that is no survivor.
    for s in 1..=3 {
        r.step(adopted(s, 1, 2));
        r.step(adopted(s, 2, 3));
    }
    r.step(adopted(5, 1, 3));
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    // A failure for another epoch is ignored too.
    r.step(msg(3, 100, Body::AdoptFailed { epoch: 2 }));
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    for s in 1..=3 {
        r.step(adopted(s, 1, 3));
    }
    assert_eq!(r.phase(), RecoveryPhase::Cas);
    // Once past adopting, a failure changes nothing.
    r.step(msg(3, 100, Body::AdoptFailed { epoch: 1 }));
    assert_eq!(r.phase(), RecoveryPhase::Cas);
}

/// A recoverer of six voters past its reports from `survivors`, the last of which holds the
/// longest log and is chosen; adopting.
fn adopting(survivors: u64) -> Recoverer {
    // Gathers for two ticks once it has three, so a fourth report counts.
    let mut r = Recoverer::new(100, record(), 2, 5);
    for s in 1..=survivors {
        r.step(report(s, 1, s));
    }
    for _ in 0..3 {
        r.tick();
    }
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    assert_eq!(r.survivors().len() as u64, survivors);
    r
}

#[test]
fn a_failed_adoption_abandons_only_for_the_chosen_holder_or_too_few_survivors() {
    // The chosen holder fails while enough survivors remain: abandoned all the same.
    let mut r = adopting(4);
    r.step(msg(4, 100, Body::AdoptFailed { epoch: 1 }));
    assert_eq!(r.phase(), RecoveryPhase::Abandoned);
    // Another survivor fails, leaving exactly the minimum of three: carries on.
    let mut r = adopting(4);
    r.step(msg(1, 100, Body::AdoptFailed { epoch: 1 }));
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    assert_eq!(r.survivors().len(), 3);
    // One more, below the minimum: abandoned.
    r.step(msg(2, 100, Body::AdoptFailed { epoch: 1 }));
    assert_eq!(r.phase(), RecoveryPhase::Abandoned);
}

#[test]
fn only_installs_of_this_epoch_after_the_cas_count() {
    let mut r = adopting(3);
    for s in 1..=3 {
        r.step(msg(
            s,
            100,
            Body::Adopted {
                epoch: 1,
                last_index: 3,
            },
        ));
    }
    assert_eq!(r.phase(), RecoveryPhase::Cas);
    // Before the CAS lands, an Installed answer means nothing.
    for s in 1..=3 {
        r.step(msg(s, 100, Body::Installed { epoch: 1 }));
    }
    r.take_cas().unwrap();
    r.cas_done(true);
    assert_eq!(r.phase(), RecoveryPhase::Installing);
    for s in 1..=3 {
        r.step(msg(s, 100, Body::Installed { epoch: 2 }));
    }
    assert_eq!(r.phase(), RecoveryPhase::Installing);
    for s in 1..=3 {
        r.step(msg(s, 100, Body::Installed { epoch: 1 }));
    }
    assert_eq!(r.phase(), RecoveryPhase::Done);
}
