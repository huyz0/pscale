//! Joins ordered by what queries counted (OQ-120), on tables with planted skew: from the third run with the
//! same constants a statement does about the work that it would in the best order (NFR-O12). Work is
//! counted here by what the nodes of the plan did, not by what the planner believes.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::sync::Arc;

use pscale_sql::cache::{Common, CommonRoom};
use pscale_sql::plan::PlanSettings;

#[path = "support/skewed.rs"]
mod skewed;

use skewed::{Case, Random, Session};

/// What one case showed.
#[derive(Debug, Default)]
struct Shown {
    /// Over all runs from the third with the same constants: the work, and that of the best order.
    settled: Vec<(f64, f64)>,
    /// The sets of constants for which more than 8 runs did over a tenth more than by guesses.
    dearer: usize,
}

/// What reading a small table takes is no matter.
const LITTLE: f64 = 60.0;

/// Runs a statement with `sets` sets of constants that take turns.
fn show(seed: u64, tables: usize, sets: usize) -> Shown {
    let case = Case::new(seed, tables);
    let mut random = Random(seed ^ 77);
    let turns: Vec<String> = (0..sets)
        .map(|_| {
            let k: Vec<i32> = (0..tables).map(|_| random.below(3) as i32).collect();
            case.sql(&k)
        })
        .collect();
    let by_guess = PlanSettings {
        feedback: false,
        ..PlanSettings::default()
    };
    let mut guessed = Session::new(&case, by_guess.clone());
    let guesses: Vec<(i64, f64)> = turns.iter().map(|sql| guessed.run(sql)).collect();
    let mut best = vec![f64::INFINITY; turns.len()];
    for order in case.orders() {
        let forced = PlanSettings {
            join_order: Some(order),
            ..by_guess.clone()
        };
        let mut forced = Session::new(&case, forced);
        for ((sql, best), (rows, _)) in turns.iter().zip(&mut best).zip(&guesses) {
            let (found, work) = forced.run(sql);
            assert_eq!(found, *rows, "{sql}");
            *best = best.min(work);
        }
    }
    let mut session = Session::new(&case, PlanSettings::default());
    let mut settled = Vec::new();
    let mut dearer = vec![0; sets];
    for round in 0..12 {
        for (i, sql) in turns.iter().enumerate() {
            let (rows, guess) = guesses[i];
            let (found, work) = session.run(sql);
            assert_eq!(found, rows, "{sql}");
            if round >= 2 {
                settled.push((work, best[i]));
            }
            dearer[i] += usize::from(work > 1.1 * guess + LITTLE);
            if std::env::var_os("PSCALE_SHOW").is_some() {
                let best = best[i];
                _ = writeln!(
                    std::io::stdout(),
                    "{seed} {round} {work:9.0} best {best:9.0} guess {guess:9.0} {sql}"
                );
            }
        }
    }
    Shown {
        settled,
        dearer: dearer.into_iter().filter(|n| *n > 8).count(),
    }
}

/// The cases of joins of `tables` tables, 10 unless `PSCALE_SEEDS` says how many.
fn cases(tables: usize, sets: usize) -> Vec<(u64, Shown)> {
    let seeds = std::env::var("PSCALE_SEEDS").ok();
    let seeds = seeds.and_then(|n| n.parse().ok()).unwrap_or(10);
    let seeds = (0..seeds).map(|s| s + 1_000 * tables as u64);
    seeds.map(|s| (s, show(s, tables, sets))).collect()
}

/// With one set of constants every run from the third does at most 1.2 times the work of the best order.
fn alone(tables: usize) {
    let mut bad = Vec::new();
    for (seed, shown) in cases(tables, 1) {
        let off = |(work, best): &&(f64, f64)| *work > 1.2 * best + LITTLE;
        let off = shown.settled.iter().filter(off).count();
        if off > 0 || shown.dearer > 0 {
            bad.push((seed, off, shown.dearer));
        }
    }
    assert!(bad.is_empty(), "seed, runs off, whether dearer: {bad:?}");
}

/// Four sets of constants that take turns do so together. One of them may do more: what its filters keep
/// is not known of tables that its plan never came to read.
fn in_turns(tables: usize) {
    let (mut work, mut best, mut dearer) = (0.0, 0.0, 0);
    let cases = cases(tables, 4);
    for (_, shown) in &cases {
        work += shown.settled.iter().map(|s| s.0).sum::<f64>();
        best += shown.settled.iter().map(|s| s.1).sum::<f64>();
        dearer += shown.dearer;
    }
    let all = 4 * cases.len();
    assert!(
        dearer * 40 <= all,
        "{dearer} of {all} are dearer than by guesses"
    );
    let said = format!("{} times the best", work / best);
    _ = writeln!(std::io::stdout(), "{said}");
    assert!(work <= 1.3 * best, "{said}");
}

#[test]
fn three_tables_are_joined_in_about_the_best_order_from_the_third_run() {
    alone(3);
}

#[test]
fn four_tables_are_joined_in_about_the_best_order_from_the_third_run() {
    alone(4);
}

#[test]
fn five_tables_are_joined_in_about_the_best_order_from_the_third_run() {
    alone(5);
}

#[test]
fn three_tables_are_joined_well_for_constants_that_take_turns() {
    in_turns(3);
}

#[test]
fn four_tables_are_joined_well_for_constants_that_take_turns() {
    in_turns(4);
}

#[test]
fn five_tables_are_joined_well_for_constants_that_take_turns() {
    in_turns(5);
}

/// AC-807: databases with one schema and tables of about the same sizes, but other rows, share plans. Their statements
/// take turns, with constants that keep one row, few or most, which most databases soon find off and have plans of
/// their own for. They do no more work than with sharing off, and after a database's first run at most one in a
/// hundred by a shared plan does over a tenth more. The largest table has up to twice `PSCALE_ROWS` rows.
fn shared(tables: usize) {
    let seeds = std::env::var("PSCALE_SEEDS").map_or(40, |n| n.parse().unwrap());
    let (mut runs, mut dearer, mut cheaper, mut works) = (0, 0, 0, [0.0; 2]);
    let most = std::env::var("PSCALE_ROWS").map_or(1_500_usize, |n| n.parse().unwrap());
    let (mut lent, mut lent_dearer) = (0, 0);
    for seed in 0..seeds {
        let room = CommonRoom::new(16 << 20);
        let common = room.set();
        // About as many rows in each: from 10 to the most, few as often as many, and half to twice that.
        let share = |random: &mut Random| random.below(1_000) as f64 / 1_000.0;
        let mut random = Random(seed + 7_000);
        let usual: Vec<f64> = (0..tables)
            .map(|_| 10.0 * (most as f64 / 10.0).powf(share(&mut random)))
            .collect();
        // Twice each, as what one counted is not for the other to know.
        let case = |d: u64| {
            let mut random = Random(seed * 100 + d);
            let size = |n: &f64| (n * 2_f64.powf(2.0 * share(&mut random) - 1.0)) as usize;
            let sizes = usual.iter().map(size).collect();
            Case::of(random, sizes, seed % 2 == 0)
        };
        let cases: Vec<[Case; 2]> = (0..6).map(|d| [case(d), case(d)]).collect();
        let session = |d: usize, common: Option<&Arc<Common>>| {
            let mut s = Session::new(
                &cases[d][usize::from(common.is_none())],
                PlanSettings::default(),
            );
            s.key.database = d as u64 + 1;
            s.common = common.cloned();
            s
        };
        let mut all: Vec<[Session<'_>; 2]> = (0..cases.len())
            .map(|d| [session(d, Some(&common)), session(d, None)])
            .collect();
        let mut random = Random(seed ^ 99);
        let mut new: BTreeSet<usize> = (0..all.len()).collect();
        for _ in 0..200 {
            let d = random.below(all.len());
            // Most ask for what is common, as most tenants do.
            let k: Vec<i32> = (0..tables)
                .map(|_| [2, 2, 2, 1, 0][random.below(5)])
                .collect();
            let sql = cases[d][0].sql(&k);
            let [(rows, with), (same, without)] = all[d].each_mut().map(|s| s.run(&sql));
            assert_eq!(rows, same, "{sql}");
            runs += 1;
            let over = with > 1.1 * without + LITTLE;
            dearer += usize::from(over);
            let counts = !new.remove(&d) && all[d][0].lent; // Of first runs both plans are guesses.

            lent += usize::from(counts);
            lent_dearer += usize::from(counts && over);
            cheaper += usize::from(without > 1.1 * with + LITTLE);
            works[0] += with;
            works[1] += without;
        }
    }
    let said = format!(
        "{dearer} of {runs} dearer, {cheaper} cheaper; {lent_dearer} of {lent} by common plans later; work {works:?}"
    );
    _ = writeln!(std::io::stdout(), "{said}");
    assert!(lent * 20 >= runs && lent_dearer * 100 <= lent, "{said}");
    assert!(works[0] <= 1.02 * works[1], "{said}");
}

#[test]
fn three_tables_are_joined_as_well_by_shared_plans() {
    shared(3);
}

#[test]
fn four_tables_are_joined_as_well_by_shared_plans() {
    shared(4);
}

#[test]
fn five_tables_are_joined_as_well_by_shared_plans() {
    shared(5);
}

/// AC-729: a join of small tables whose filters keep far more than guessed takes about the work of
/// the best order the first time, when all is a guess: it never makes all pairs of several tables.
fn first_runs(tables: usize) {
    let seeds = std::env::var("PSCALE_SEEDS").map_or(20, |n| n.parse().unwrap());
    let (mut worst, mut works) = (0.0_f64, [0.0; 2]);
    for seed in 0..seeds {
        let mut random = Random(seed + 9_000 * tables as u64);
        let sizes = (0..tables).map(|_| 50 + random.below(141)).collect();
        let case = Case::of(random, sizes, seed % 2 == 0);
        let by_guess = PlanSettings {
            feedback: false,
            ..PlanSettings::default()
        };
        let mut random = Random(seed ^ 55);
        for all in [true, false] {
            let k = (0..tables).map(|_| if all { 2 } else { random.below(3) as i32 });
            let sql = case.sql(&k.collect::<Vec<_>>());
            let (found, work) = Session::new(&case, by_guess.clone()).run(&sql);
            let mut best = f64::INFINITY;
            for order in case.orders() {
                let forced = PlanSettings {
                    join_order: Some(order),
                    ..by_guess.clone()
                };
                let (rows, work) = Session::new(&case, forced).run(&sql);
                assert_eq!(rows, found, "{sql}");
                best = best.min(work);
            }
            worst = worst.max(work / (best + LITTLE));
            works[0] += work;
            works[1] += best;
        }
    }
    let said = format!("at most {worst} times the best, work {works:?}");
    _ = writeln!(std::io::stdout(), "{said}");
    assert!(worst <= 1.2, "{said}");
}

#[test]
fn small_tables_are_not_paired_by_guesses() {
    for tables in 3..=6 {
        first_runs(tables);
    }
}

/// AC-729: an index over the keys of two small tables finds the few rows of a large one that a pair of theirs has. Once
/// their filters are counted, that pair is made, though nothing joins the two.
#[test]
fn a_pair_that_an_index_finds_rows_by_is_made_once_it_is_counted() {
    let mut case = Case::of(Random(5), vec![200_000, 400, 400], true);
    case.db
        .of
        .apply_ddl("create index t0_both on t0 (r0, r1)")
        .unwrap();
    let sql = case.sql(&[2, 0, 0]).replace("t0.k = 2 and ", "");
    let forced = PlanSettings {
        join_order: Some(vec![1, 2, 0]),
        feedback: false,
        ..PlanSettings::default()
    };
    let (rows, best) = Session::new(&case, forced).run(&sql);
    let mut session = Session::new(&case, PlanSettings::default());
    let runs: Vec<_> = (0..5).map(|_| session.run(&sql)).collect();
    assert!(runs.iter().all(|r| r.0 == rows), "{rows}: {runs:?}");
    assert!(
        runs[2..].iter().all(|r| r.1 <= 1.2 * best),
        "{best}: {runs:?}"
    );
}
