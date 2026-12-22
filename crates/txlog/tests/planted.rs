//! AC-16's planted failures: each recovery rule, switched off, makes some seed of the fault
//! matrix lose or contradict an acknowledged commit, seen red. These runs turn check-quorum
//! off: with it, a voter that hears a leader ignores promises and a leader without a quorum
//! steps down, which hides most of what the recovery rules guard against. The rules must hold
//! without that help, and the production rules pass the same seeds. (The current-term commit
//! rule is `pscale-raft`'s AC-1, seen red in its figure-8 and safety tests.)

mod common;

use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

use common::matrix::{Plan, run, settings};
use pscale_raft::{ConfigRecord, NodeId, Recoverer, Rules};
use pscale_txlog::Settings;

/// Seeds tried before a planted failure counts as not found.
const TRIES: u64 = 40;

fn plans() -> [Plan; 5] {
    [
        Plan {
            lose_az: true,
            partitions: true,
            loss: 0.02,
            duplicate: 0.02,
            ..Plan::default()
        },
        Plan {
            isolate_pair: true,
            loss: 0.01,
            ..Plan::default()
        },
        Plan {
            lose_az: true,
            lose_one_more: true,
            crashes: true,
            ..Plan::default()
        },
        Plan {
            lose_az: true,
            lose_one_more: true,
            partitions: true,
            loss: 0.02,
            ..Plan::default()
        },
        Plan {
            partitions: true,
            crashes: true,
            old_leader: true,
            ..Plan::default()
        },
    ]
}

/// The first of `seeds` whose run fails under `s`, if any, each tried with every plan.
fn first_failure(s: &Settings, seeds: Range<u64>) -> Option<(u64, String)> {
    std::panic::set_hook(Box::new(|_| {}));
    let mut found = None;
    'out: for seed in seeds {
        for plan in plans() {
            let s = s.clone();
            if let Err(e) = catch_unwind(AssertUnwindSafe(|| run(seed, plan, s))) {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                found = Some((seed, msg));
                break 'out;
            }
        }
    }
    let _ = std::panic::take_hook();
    found
}

/// The planted runs' settings: no check-quorum, and recoveries that start soon and race.
fn base() -> Settings {
    let mut s = settings();
    s.raft.check_quorum = false;
    s.recover_after_ticks = 150;
    s
}

fn with_rules(f: impl Fn(&mut Rules)) -> Settings {
    let mut s = base();
    f(&mut s.raft.rules);
    s
}

macro_rules! recoverer_without {
    ($name:ident, $field:ident) => {
        fn $name(me: NodeId, rec: ConfigRecord, g: u64, r: u64) -> Recoverer {
            let mut rules = Rules::default();
            rules.$field = false;
            Recoverer::new_with_rules(me, rec, g, r, rules)
        }
    };
}
recoverer_without!(no_min_three, min_three);
recoverer_without!(no_adopt, adopt_chosen);

fn expect_red(what: &str, s: Settings) {
    match first_failure(&s, 0..TRIES) {
        // The run lost or contradicted an acknowledged commit, not something else.
        Some((seed, msg)) => assert!(
            msg.contains("AckSurvives")
                || msg.contains("AckedAgree")
                || msg.contains("LeaderComplete"),
            "{what} off: seed {seed} failed otherwise: {msg}"
        ),
        None => panic!("{what} off: no seed failed"),
    }
}

/// A quarter of the seeds the planted failures get, so that the quarters run side by side.
fn production_rules_pass(quarter: u64) {
    let each = TRIES / 4;
    if let Some((seed, msg)) = first_failure(&base(), quarter * each..(quarter + 1) * each) {
        panic!("seed {seed}: {msg}");
    }
}

#[test]
fn the_production_rules_pass_the_first_quarter_of_the_seeds() {
    production_rules_pass(0);
}

#[test]
fn the_production_rules_pass_the_second_quarter_of_the_seeds() {
    production_rules_pass(1);
}

#[test]
fn the_production_rules_pass_the_third_quarter_of_the_seeds() {
    production_rules_pass(2);
}

#[test]
fn the_production_rules_pass_the_last_quarter_of_the_seeds() {
    production_rules_pass(3);
}

#[test]
fn without_the_promise() {
    expect_red("promise_fences", with_rules(|r| r.promise_fences = false));
}

#[test]
fn without_the_promise_binding() {
    expect_red("promise_binding", with_rules(|r| r.promise_binding = false));
}

#[test]
fn without_three_recoverers() {
    let mut s = base();
    s.recoverer = no_min_three;
    expect_red("min_three", s);
}

#[test]
fn without_adopting_the_chosen_log() {
    let mut s = base();
    s.recoverer = no_adopt;
    expect_red("adopt_chosen", s);
}
