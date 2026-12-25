//! Indexes over logs, on several instances, against a model of the rows (AC-10 to AC-12, AC-14).

mod alone;
mod beside;
mod builds;
mod columns;
#[path = "../common/mod.rs"]
mod common;
mod near;
mod node;
mod paged;
mod ranked;
mod rows;
mod steps;
mod table;
mod words;
mod world;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use pscale_blob::Faults;
use steps::Fault;
use world::{INDEXES, World};

/// The store refuses some requests, and some that it served seem to fail.
const FLAKY: Faults = Faults {
    server_error: 0.2,
    lost_response: 0.2,
    ..Faults::NONE
};
const DOWN: Faults = Faults {
    server_error: 1.0,
    ..Faults::NONE
};

/// What a run tells, with `--nocapture`.
#[expect(clippy::print_stdout, reason = "a run tells what it found")]
fn say(what: &str) {
    println!("{what}");
}

/// A life of the buckets. What is wrong with it, if anything; otherwise the searches, and how
/// many of them were refused; and the pages that had to go.
fn run(
    seed: u64,
    planted: Option<Fault>,
    wide: bool,
) -> Result<(u64, u64, BTreeMap<String, u64>), String> {
    let mut w = World::of(seed, wide);
    w.planted = planted;
    let trouble = seed % 4;
    for _ in 0..160 {
        let buckets: Vec<u64> = w.buckets.keys().copied().collect();
        let b = buckets[w.rng.next(buckets.len() as u64) as usize];
        let i = w.rng.next(3) as usize;
        let n = w.rng.next(INDEXES.len() as u64) as usize;
        // Trouble ends sooner than it comes.
        if w.revoked[n] && w.rng.one_in(4) {
            w.revoke(n, false);
        }
        if !w.instances[i].squeeze.is_empty() && w.rng.one_in(4) {
            w.squeeze(i);
        }
        if w.faulty && w.rng.one_in(8) {
            w.store_faults(Faults::NONE);
        }
        let step = w.rng.next(100);
        w.trace(|| format!("step {step} b{b} i{i} n{n} ts{}", w.ts));
        match step {
            0..25 => w.commit(),
            25..45 => {
                // One that is not current mostly hurries.
                let hurry = !w.serves(b, i, n) && !w.rng.one_in(4);
                let most = if hurry {
                    usize::MAX
                } else {
                    1 + w.rng.next(8) as usize
                };
                w.pump(b, i, n, most);
                w.search(b, i, n)?;
            }
            45..60 => w.search(b, i, n)?,
            60..67 => w.fold(b, i),
            67..72 => w.merge(b, i, n, false),
            72..84 if !w.work.is_empty() => {
                let at = w.rng.next(w.work.len() as u64) as usize;
                w.advance(at)?;
            }
            84..90 => w.follow(b, i, n),
            90..93 => w.mend(b, i, n),
            93 => w.restart(i),
            94 if w.rng.one_in(2) => w.build(b, i, n),
            95 if w.buckets.len() < 3 && w.rng.one_in(2) => w.split(b),
            96 => w.change_log(b, i)?,
            97 if trouble & 1 > 0 => {
                let revoked = !w.revoked[n];
                w.revoke(n, revoked);
            }
            98 if trouble & 1 > 0 => w.squeeze(i),
            99 if trouble & 2 > 0 => {
                let faults = match w.rng.next(4) {
                    0 => FLAKY,
                    1 => DOWN,
                    _ => Faults::NONE,
                };
                w.store_faults(faults);
            }
            _ => {}
        }
        w.audit()?;
    }
    w.settle()?;
    Ok((w.searches, w.evicted, w.refused))
}

/// Seeds of a run: more of them with `PSCALE_SEARCH_SEEDS`, or just `PSCALE_SEARCH_SEED`.
fn seeds(part: u64, most: u64) -> impl Iterator<Item = u64> {
    let set = |name| Some(std::env::var(name).ok()?.parse::<u64>().unwrap());
    let one = set("PSCALE_SEARCH_SEED").map(|seed| seed..=seed);
    let seeds = one.unwrap_or(1..=set("PSCALE_SEARCH_SEEDS").unwrap_or(most));
    seeds.filter(move |seed| seed % 4 == part)
}

fn every_answer_is_right(part: u64, wide: bool) {
    let (mut searches, mut evicted, mut refused) = (0, 0, BTreeMap::new());
    for seed in seeds(part, if wide { 16 } else { 48 }) {
        let (s, e, r) = run(seed, None, wide).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        searches += s;
        evicted += e;
        for (why, count) in r {
            *refused.entry(why).or_insert(0) += count;
        }
    }
    say(&format!(
        "of {searches} searches refused: {refused:?}; {evicted} pages went"
    ));
    assert_eq!(evicted > 0, wide);
    let refused: u64 = refused.values().sum();
    assert!(refused * 5 <= searches, "more than a fifth");
}

#[test]
fn every_answer_is_right_in_calm() {
    every_answer_is_right(0, false);
}

#[test]
fn every_answer_is_right_by_page_in_calm() {
    every_answer_is_right(0, true);
}

#[test]
fn every_answer_is_right_with_revokes_and_little_memory() {
    every_answer_is_right(1, false);
}

#[test]
fn every_answer_is_right_by_page_with_revokes_and_little_memory() {
    every_answer_is_right(1, true);
}

#[test]
fn every_answer_is_right_with_a_failing_store() {
    every_answer_is_right(2, false);
}

#[test]
fn every_answer_is_right_by_page_with_a_failing_store() {
    every_answer_is_right(2, true);
}

#[test]
fn every_answer_is_right_with_all_of_it() {
    every_answer_is_right(3, false);
}

#[test]
fn every_answer_is_right_by_page_with_all_of_it() {
    every_answer_is_right(3, true);
}

/// Some run fails, and for what the fault did.
fn is_found(fault: Fault, by: &str) {
    let found = (1..=200).find(|seed| {
        let run = catch_unwind(AssertUnwindSafe(|| run(*seed, Some(fault), false)));
        let said = match run {
            Ok(Ok(_)) => return false,
            Ok(Err(e)) => e,
            Err(panic) => panic.downcast_ref().cloned().unwrap_or_default(),
        };
        said.contains(by)
    });
    say(&format!("{fault:?}: seed {found:?}"));
    assert!(found.is_some(), "{fault:?} is not found");
}

#[test]
fn a_set_edited_before_the_put_is_found() {
    is_found(Fault::EditsFirst, "not what was written");
}

#[test]
fn a_merge_after_a_newer_seal_is_found() {
    is_found(Fault::MergeLast, "wrong answer");
}

#[test]
fn a_child_without_its_range_is_found() {
    is_found(Fault::ChildWithoutRange, "wrong answer");
}

#[test]
fn a_horizon_that_is_not_recorded_is_found() {
    is_found(Fault::HorizonLost, "TooOld");
}

#[test]
fn a_build_that_forgets_changes_is_found() {
    is_found(Fault::BuildForgetsChanges, "wrong answer");
}

#[test]
fn a_name_used_twice_is_found() {
    is_found(Fault::NameTwice, "not what was written");
}

#[test]
fn a_commit_applied_while_behind_is_found() {
    is_found(Fault::AppliesWhileBehind, "wrong answer");
}

#[test]
fn a_seal_without_the_merge_before_it_is_found() {
    is_found(Fault::SealWithoutMerge, "wrong answer");
}

/// Its positions start again at zero, below those that the segments of the last log reach: what
/// is sealed from it is not taken for something that is there already.
#[test]
fn a_new_log_starts_below_the_positions_of_the_last() {
    let mut w = World::new(5);
    for _ in 0..6 {
        for _ in 0..4 {
            w.commit();
        }
        // The last log's position, once: then fewer, more of them later.
        w.change_log(7, 0).unwrap();
        for commits in [4, 1, 3] {
            for _ in 0..commits {
                w.commit();
            }
            w.fold(7, 0);
            while !w.work.is_empty() {
                w.advance(0).unwrap();
            }
            for i in 0..3 {
                for n in 0..INDEXES.len() {
                    w.instances[i].slots.remove(&(7, n));
                    assert!(w.pump(7, i, n, usize::MAX));
                    w.search_at(7, i, n, 0).unwrap();
                }
            }
        }
    }
    assert_eq!(w.refused, std::collections::BTreeMap::new());
}
