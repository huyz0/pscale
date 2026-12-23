//! AC-16: the fault matrix. Six voters two per AZ on the Tokyo profile under loss,
//! duplication, reordering, one-way and two-way partitions, crash-restart with lost and torn
//! unsynced writes, a whole AZ lost, AZ plus one node lost with automatic recovery, racing
//! recoverers, a partitioned old leader returning, and AZ+1 in both windows of a membership
//! change. Every apply is checked as it happens
//! (`AckedAgree`), and at the end every acknowledged record is applied by every live voter
//! (`AckSurvives`). Every seal is logged: no (key, nonce) pair seals two plaintexts (AC-14).

mod common;

use common::matrix::{Plan, run, settings};

/// Seeds per scenario in a normal run (AC-16 asks for at least 100 in all).
const SEEDS: u64 = 20;

#[test]
fn loss_duplication_and_reordering() {
    for seed in 0..SEEDS {
        run(
            seed,
            Plan {
                loss: 0.03,
                duplicate: 0.03,
                bursts: seed % 2 == 1,
                ..Plan::default()
            },
            settings(),
        );
    }
}

#[test]
fn one_way_and_two_way_partitions_and_crash_restarts() {
    for seed in 100..100 + SEEDS {
        run(
            seed,
            Plan {
                loss: 0.01,
                partitions: true,
                crashes: true,
                bursts: seed % 2 == 0,
                ..Plan::default()
            },
            settings(),
        );
    }
}

#[test]
fn a_whole_az_lost_and_an_old_leader_returning() {
    for seed in 200..200 + SEEDS {
        run(
            seed,
            Plan {
                lose_az: true,
                old_leader: true,
                crashes: true,
                ..Plan::default()
            },
            settings(),
        );
    }
}

#[test]
fn az_plus_one_lost_recovers_automatically() {
    for seed in 300..300 + SEEDS {
        let shared = run(
            seed,
            Plan {
                lose_az: true,
                lose_one_more: true,
                ..Plan::default()
            },
            settings(),
        );
        let c = shared.config.borrow();
        assert_eq!(c.record.epoch, 1, "seed {seed}: recovered once");
        // AC-17: each recovery started with one GET and CASed at most twice, its claim and its
        // configuration; no leader wrote.
        assert!(
            c.recoverer_puts >= 2 && c.recoverer_puts <= 2 * c.gets,
            "seed {seed}"
        );
        assert_eq!(c.puts, c.recoverer_puts, "seed {seed}");
        assert_eq!(c.record.voters.len(), 3, "seed {seed}: the three survivors");
    }
}

#[test]
fn racing_recoverers_with_faults() {
    let mut s = settings();
    // Every survivor gives up on the leader at nearly the same time.
    s.recover_after_ticks = 150;
    for seed in 400..400 + SEEDS {
        run(
            seed,
            Plan {
                loss: 0.02,
                duplicate: 0.02,
                lose_az: true,
                lose_one_more: true,
                partitions: true,
                ..Plan::default()
            },
            s.clone(),
        );
    }
}

#[test]
fn az_plus_one_during_a_membership_change_in_both_windows() {
    for window in [1, 2] {
        for seed in 500..500 + SEEDS / 2 {
            let shared = run(
                seed,
                Plan {
                    change_window: window,
                    loss: 0.01,
                    ..Plan::default()
                },
                settings(),
            );
            let c = shared.config.borrow();
            // Joint, AZ+1 leaves no majority of the outgoing six: only recovery ends it. With
            // the new five, three may remain and elect a leader without one.
            if window == 1 {
                assert!(c.record.epoch >= 1, "seed {seed}: recovered");
            }
            assert!(c.record.outgoing.is_empty(), "seed {seed}: not left joint");
        }
    }
}

/// Logs that lose what was applied: a member that was away begins anew, also as the survivor of an
/// AZ and one more, in the adoption itself.
#[test]
fn logs_without_their_first_entries_through_faults_and_recovery() {
    let mut s = settings();
    s.retained_bytes = 300;
    let (mut resets, mut adopted) = (0, 0);
    for seed in 600..600 + 2 * SEEDS {
        let shared = run(
            seed,
            Plan {
                loss: 0.02,
                duplicate: 0.02,
                partitions: true,
                crashes: true,
                lose_az: seed % 2 == 0,
                lose_one_more: seed % 2 == 0,
                purge: true,
                ..Plan::default()
            },
            s.clone(),
        );
        let o = shared.oracle.borrow();
        (resets, adopted) = (resets + o.resets, adopted + o.adopted_anew);
    }
    assert!(resets > SEEDS && adopted >= 2, "{resets} {adopted}");
}
