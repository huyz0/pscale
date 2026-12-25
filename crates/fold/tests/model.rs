//! AC-102, AC-103: compaction against the `BTreeMap` model of the whole history.

mod common;

use common::{Commit, Op, Store, TestKeys, key, model, table_range};
use proptest::prelude::*;
use pscale_fold::compact::{Options, Policy, plan};
use pscale_sst::manifest::SstSet;

fn op() -> impl Strategy<Value = Op> {
    (0u8..10, 1u64..=2, 0u32..2, 0u32..12, any::<u8>()).prop_map(|(kind, db, t, k, v)| match kind {
        0 => Op::Range(table_range(db, t)),
        1..=3 => Op::Del(key(db, t, k)),
        _ => Op::Put(key(db, t, k), vec![v; 1 + (k as usize % 5)]),
    })
}

/// Commits with unique timestamps in any order: the log order is the vector's.
fn history() -> impl Strategy<Value = Vec<Commit>> {
    proptest::collection::vec(op(), 1..70).prop_flat_map(|ops| {
        let n = ops.len() as u64;
        Just((1..=n).collect::<Vec<u64>>())
            .prop_shuffle()
            .prop_map(move |ts| ts.into_iter().zip(ops.clone()).collect())
    })
}

/// A step after a fold: a policy and how far toward its bound the horizon moves. A high ratio
/// lets L0 build up past a small `l0_files_max`, a backlog the planner caps.
fn step() -> impl Strategy<Value = (Policy, u8)> {
    (
        1usize..5,
        1usize..9,
        prop_oneof![1u64..100, 1000u64..5000],
        prop_oneof![50u64..300, Just(u64::MAX)],
        any::<u8>(),
    )
        .prop_map(|(merge, max, ratio, alike, h)| {
            (
                Policy {
                    l0_ratio_pct: ratio,
                    // Below the L0 count at times, so the planner's cap on L0 runs too.
                    l0_files_max: max,
                    l0_merge_files: merge,
                    l0_alike_pct: alike,
                },
                h,
            )
        })
}

fn small() -> Options {
    Options {
        target_bytes: 600,
        max_bytes: 1500,
        writer: pscale_sst::WriterOptions {
            block_size: 300,
            ..Options::default().writer
        },
        ..Options::default()
    }
}

/// AC-102: after any sequence of folds and jobs, at every snapshot from the horizon to past
/// the newest commit, the set reads as the model of every folded commit. The horizon never
/// passes an unfolded commit (OQ-54's contract), whatever the log order.
fn reads_equal_the_model(
    commits: Vec<Commit>,
    chunks: Vec<usize>,
    steps: Vec<(Policy, u8)>,
) -> Result<(), TestCaseError> {
    let keys = TestKeys::new();
    let mut set = SstSet::default();
    let mut store = Store::default();
    let opts = small();
    let max_ts = commits.len() as u64;
    let (mut at, mut seq, mut horizon) = (0usize, 0u64, 0u64);
    let mut steps = steps.into_iter().cycle();
    for c in chunks {
        if at == commits.len() {
            break;
        }
        let end = (at + c).min(commits.len());
        seq += 1;
        store.fold(&mut set, &commits[at..end], seq, &keys);
        at = end;
        for _ in 0..2 {
            let (policy, frac) = steps.next().expect("cycled");
            let bound = commits[at..]
                .iter()
                .map(|(t, _)| t - 1)
                .min()
                .unwrap_or(max_ts + 1);
            if bound > horizon {
                horizon += (bound - horizon) * u64::from(frac) / 255;
            }
            let Some(job) = plan(&set, &policy, horizon) else {
                continue;
            };
            let out = store.run(&job, &set, &keys, &opts).unwrap();
            out.edit(&job, &mut set).unwrap();
            for s in horizon..=max_ts + 1 {
                prop_assert_eq!(
                    store.read(&set, &keys, s),
                    model(&commits[..at], &[], s),
                    "snapshot {} after a job at horizon {} (bottom {})",
                    s,
                    horizon,
                    job.bottom
                );
            }
        }
    }
    Ok(())
}

// AC-102's 1,000 cases as four tests of 250, so each finishes inside a test runner's per-test
// limit under coverage instrumentation, and they run in parallel.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(250))]
    #[test]
    fn reads_at_every_retained_snapshot_equal_the_model_1(
        commits in history(),
        chunks in proptest::collection::vec(1usize..12, 1..10),
        steps in proptest::collection::vec(step(), 1..12),
    ) {
        reads_equal_the_model(commits, chunks, steps)?;
    }

    #[test]
    fn reads_at_every_retained_snapshot_equal_the_model_2(
        commits in history(),
        chunks in proptest::collection::vec(1usize..12, 1..10),
        steps in proptest::collection::vec(step(), 1..12),
    ) {
        reads_equal_the_model(commits, chunks, steps)?;
    }

    #[test]
    fn reads_at_every_retained_snapshot_equal_the_model_3(
        commits in history(),
        chunks in proptest::collection::vec(1usize..12, 1..10),
        steps in proptest::collection::vec(step(), 1..12),
    ) {
        reads_equal_the_model(commits, chunks, steps)?;
    }

    #[test]
    fn reads_at_every_retained_snapshot_equal_the_model_4(
        commits in history(),
        chunks in proptest::collection::vec(1usize..12, 1..10),
        steps in proptest::collection::vec(step(), 1..12),
    ) {
        reads_equal_the_model(commits, chunks, steps)?;
    }
}

/// AC-103: a bottom job at a horizon above every commit leaves one put per live row and no
/// delete or range tombstone; at horizon 0 it drops nothing.
#[test]
fn a_bottom_job_above_every_commit_leaves_only_live_rows() {
    let keys = TestKeys::new();
    let mut commits: Vec<Commit> = Vec::new();
    let mut ts = 0;
    let mut next = || {
        ts += 1;
        ts
    };
    for k in 0..40 {
        commits.push((next(), Op::Put(key(1, 0, k), vec![1; 10])));
        commits.push((next(), Op::Put(key(1, 0, k), vec![2; 10])));
        if k % 3 == 0 {
            commits.push((next(), Op::Del(key(1, 0, k))));
        }
    }
    commits.push((next(), Op::Range(table_range(2, 0))));
    for k in 0..10 {
        commits.push((next(), Op::Put(key(2, 1, k), vec![3; 10])));
    }
    let n = commits.len() as u64;
    for (horizon, rows, tombs) in [(n + 5, 26 + 10, 0), (0, commits.len() as u64 - 1, 1)] {
        let mut set = SstSet::default();
        let mut store = Store::default();
        let half = commits.len() / 2;
        store.fold(&mut set, &commits[..half], 1, &keys);
        store.fold(&mut set, &commits[half..], 2, &keys);
        let policy = Policy {
            l0_merge_files: 2,
            ..Policy::default()
        };
        let job = plan(&set, &policy, horizon).expect("two L0 files and no run");
        assert!(job.bottom && job.level == 1);
        let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
        assert_eq!(out.stats.written, rows, "horizon {horizon}");
        assert_eq!(out.stats.tombstones, tombs, "horizon {horizon}");
        let written: u64 = out.outputs.iter().map(|o| o.meta.entries).sum();
        assert_eq!(written, rows);
        out.edit(&job, &mut set).unwrap();
        assert_eq!(store.read(&set, &keys, n + 5), model(&commits, &[], n + 5));
    }
}
