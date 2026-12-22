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
    let mut r = common::claimed(100, record(), 0, 3);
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
fn a_claim_waits_for_enough_voters_willing_in_the_records_epoch() {
    let record = ConfigRecord {
        epoch: 4,
        claimed: 6,
        ..record()
    };
    let mut r = Recoverer::new(100, record, 0, 3);
    assert_eq!((r.epoch(), r.phase()), (7, RecoveryPhase::Asking));
    let willing = |from, epoch| msg(from, 100, Body::Willing { epoch });
    // No voters, and another epoch.
    for s in 7..=9 {
        r.step(willing(s, 4));
    }
    for s in 1..=3 {
        r.step(willing(s, 5));
    }
    r.step(willing(1, 4));
    r.step(willing(1, 4));
    r.step(willing(2, 4));
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Asking);
    assert!(r.take_cas().is_none());
    r.take_messages();
    // It asks those again that have not answered.
    r.tick();
    r.tick();
    let again: Vec<u64> = r.take_messages().iter().map(|m| m.to).collect();
    assert_eq!(again, [3, 4, 5, 6]);
    r.step(willing(3, 4));
    assert_eq!(r.phase(), RecoveryPhase::Claiming);
    let claim = r.take_cas().unwrap();
    assert_eq!((claim.epoch, claim.claimed, claim.voters.len()), (4, 7, 6));
    r.cas_done(true);
    assert_eq!(r.phase(), RecoveryPhase::Promising);
}

#[test]
fn only_adoptions_of_the_chosen_log_in_this_epoch_count() {
    let mut r = common::claimed(100, record(), 0, 3);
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
    let mut r = common::claimed(100, record(), 2, 5);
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

/// What a recoverer sent, as (destination, kind) pairs.
fn sent(r: &mut Recoverer) -> Vec<(u64, &'static str)> {
    r.take_messages()
        .iter()
        .map(|m| {
            let kind = match m.body {
                Body::Promise { .. } => "promise",
                Body::AdoptFrom { .. } => "adopt",
                Body::Install { .. } => "install",
                _ => "other",
            };
            (m.to, kind)
        })
        .collect()
}

#[test]
fn a_recoverer_resends_each_phase_every_retry_ticks_counted_from_the_phase_start() {
    // Gathers 4 ticks once it has three reports, resends every 3.
    let mut r = common::claimed(100, record(), 4, 3);
    assert_eq!(sent(&mut r).len(), 6);
    r.step(report(1, 1, 1));
    r.tick();
    r.tick();
    assert!(sent(&mut r).is_empty());
    r.tick();
    let again: Vec<u64> = sent(&mut r).iter().map(|m| m.0).collect();
    assert_eq!(
        again,
        vec![2, 3, 4, 5, 6],
        "promises resent to the silent at tick 3"
    );
    r.step(report(2, 1, 2));
    r.step(report(3, 1, 3));
    // Three reports at tick 3; the gather window counts from the phase start (tick 0).
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Adopting, "gathered at tick 4");
    assert_eq!(
        sent(&mut r),
        vec![(3, "adopt")],
        "one AdoptFrom on entering, no resend"
    );
    for _ in 0..2 {
        r.tick();
        assert!(sent(&mut r).is_empty());
    }
    r.tick();
    assert_eq!(
        sent(&mut r),
        vec![(3, "adopt")],
        "resent 3 ticks after the phase began"
    );
}

#[test]
fn adopting_waits_out_the_gather_window_unless_every_survivor_adopted() {
    // Every survivor adopted: on at once, with no tick.
    let mut r = common::claimed(100, record(), 10, 3);
    for s in 1..=6 {
        r.step(report(s, 1, s));
    }
    assert_eq!(
        r.phase(),
        RecoveryPhase::Adopting,
        "all six reported: no wait"
    );
    for s in 1..=6 {
        r.step(msg(
            s,
            100,
            Body::Adopted {
                epoch: 1,
                last_index: 6,
            },
        ));
    }
    assert_eq!(r.phase(), RecoveryPhase::Cas);

    // Three of four adopted, the chosen holder among them: waits the gather window counted
    // from the start of adopting, then goes on without the fourth.
    let mut r = common::claimed(100, record(), 2, 50);
    for s in 1..=4 {
        r.step(report(s, 1, s));
    }
    r.tick();
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    for s in 2..=4 {
        r.step(msg(
            s,
            100,
            Body::Adopted {
                epoch: 1,
                last_index: 4,
            },
        ));
    }
    r.tick();
    assert_eq!(
        r.phase(),
        RecoveryPhase::Adopting,
        "one tick into a window of two"
    );
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Cas);
    assert_eq!(r.survivors().len(), 3, "only adopters join");
}

#[test]
fn a_recoverer_gives_up_after_ten_resends_without_progress_but_never_while_installing() {
    use pscale_raft::GIVE_UP_RETRIES;
    let retry = 3;
    let limit = GIVE_UP_RETRIES * retry;
    // Promising with too few reports.
    let mut r = common::claimed(100, record(), 0, retry);
    r.step(report(1, 1, 1));
    for _ in 0..limit {
        r.tick();
    }
    assert_eq!(
        r.phase(),
        RecoveryPhase::Promising,
        "still trying at the limit"
    );
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Abandoned);
    // Adopting while the chosen holder never answers; the clock restarts with the phase.
    let mut r = common::claimed(100, record(), 0, retry);
    for _ in 0..5 {
        r.tick();
    }
    for s in 1..=3 {
        r.step(report(s, 1, s));
    }
    assert_eq!(r.phase(), RecoveryPhase::Adopting, "entered at tick 5");
    for _ in 0..limit {
        r.tick();
    }
    assert_eq!(r.phase(), RecoveryPhase::Adopting);
    r.tick();
    assert_eq!(r.phase(), RecoveryPhase::Abandoned);
    // Installing: the record is written, so it keeps resending.
    let mut r = common::claimed(100, record(), 0, retry);
    for s in 1..=3 {
        r.step(report(s, 1, 3));
    }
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
    r.take_cas().unwrap();
    r.cas_done(true);
    for _ in 0..limit * 3 {
        r.tick();
    }
    assert_eq!(r.phase(), RecoveryPhase::Installing);
}
