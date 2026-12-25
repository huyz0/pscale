//! AC-107, AC-108: which job `plan` picks, at each threshold and one below.

mod common;

use common::{Commit, Op, Store, TestKeys, key};
use pscale_fold::compact::{Options, Policy, plan};
use pscale_sst::manifest::SstSet;

/// A set with a run of `run_rows` rows (none: no run) and `l0` L0 SSTs of one row each.
fn set(run_rows: u32, l0: u64) -> SstSet {
    let keys = TestKeys::new();
    let mut store = Store::default();
    let mut set = SstSet::default();
    let mut ts = 0;
    if run_rows > 0 {
        let rows: Vec<Commit> = (0..run_rows)
            .map(|k| {
                ts += 1;
                (ts, Op::Put(key(1, 0, k), vec![7; 100]))
            })
            .collect();
        store.fold(&mut set, &rows, 1, &keys);
        let job = plan(
            &set,
            &Policy {
                l0_merge_files: 1,
                ..Policy::default()
            },
            0,
        )
        .unwrap();
        let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
        out.edit(&job, &mut set).unwrap();
        assert!(set.ssts.iter().all(|e| e.level == 1));
    }
    for s in 0..l0 {
        ts += 1;
        let row = vec![(ts, Op::Put(key(1, 0, s as u32), vec![1; 10]))];
        store.fold(&mut set, &row, s + 2, &keys);
    }
    set
}

fn bytes(set: &SstSet, level: u8) -> u64 {
    set.ssts
        .iter()
        .filter(|e| e.level == level)
        .map(|e| e.meta.object_len)
        .sum()
}

/// Never by ratio: only the file counts decide.
fn by_files(files_max: usize, merge: usize) -> Policy {
    Policy {
        l0_ratio_pct: u64::MAX / 1_000_000,
        l0_files_max: files_max,
        l0_merge_files: merge,
        l0_alike_pct: 300,
    }
}

#[test]
fn no_l0_no_job() {
    assert!(plan(&set(500, 0), &Policy::default(), 0).is_none());
    assert!(plan(&SstSet::default(), &Policy::default(), 0).is_none());
}

/// AC-108: `l0_files_max` sends L0 into the run whatever its bytes; one below, L0 into L0.
#[test]
fn l0_files_max_sends_l0_into_the_run() {
    let s = set(2_000, 20);
    let job = plan(&s, &by_files(20, 8), 9).unwrap();
    assert_eq!((job.level, job.inputs.len(), job.seq), (1, 21, 0));
    assert!(job.bottom);
    let job = plan(&s, &by_files(21, 8), 9).unwrap();
    assert_eq!((job.level, job.inputs.len()), (0, 20));
}

/// AC-109: a backlog past `l0_files_max` sends only the oldest `l0_files_max` L0 files, so a
/// job's inputs stay bounded; the rest still touch its range, so it is not a bottom job.
#[test]
fn a_backlog_takes_the_oldest_l0_files_max() {
    let s = set(2_000, 25);
    let job = plan(&s, &by_files(20, 8), 9).unwrap();
    assert_eq!((job.level, job.inputs.len()), (1, 21));
    let mut seqs: Vec<u64> = job
        .inputs
        .iter()
        .filter(|e| e.level == 0)
        .map(|e| e.seq)
        .collect();
    seqs.sort_unstable();
    let mut l0: Vec<u64> = s
        .ssts
        .iter()
        .filter(|e| e.level == 0)
        .map(|e| e.seq)
        .collect();
    l0.sort_unstable();
    assert_eq!(seqs, l0[..20]);
    assert!(!job.bottom);
}

/// AC-108: L0 bytes at `l0_ratio_pct` of the run's go into the run; one percent more is
/// needed than they have, and they stay.
#[test]
fn l0_ratio_sends_l0_into_the_run() {
    let s = set(300, 3);
    let pct = bytes(&s, 0) * 100 / bytes(&s, 1);
    let at = Policy {
        l0_ratio_pct: pct,
        ..by_files(20, 8)
    };
    let job = plan(&s, &at, 0).unwrap();
    assert_eq!((job.level, job.inputs.len()), (1, 4));
    let above = Policy {
        l0_ratio_pct: pct + 1,
        ..by_files(20, 8)
    };
    assert!(
        plan(&s, &above, 0).is_none(),
        "3 files, under the merge count"
    );
}

/// AC-107, AC-108: at `l0_merge_files` above a run, L0 merges into one L0 at the newest
/// input's seq, every L0 file in seq order, and is not a bottom job (the run is older);
/// one file fewer, nothing.
#[test]
fn l0_merge_files_merges_l0_into_l0() {
    let s = set(2_000, 8);
    let job = plan(&s, &by_files(20, 8), 0).unwrap();
    assert_eq!((job.level, job.inputs.len(), job.seq), (0, 8, 9));
    let seqs: Vec<u64> = job.inputs.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (2..=9).collect::<Vec<_>>());
    assert!(!job.bottom, "the run touches its range and is not an input");
    assert!(plan(&set(2_000, 7), &by_files(20, 8), 0).is_none());
}

/// With no run yet, `l0_merge_files` makes the run: a bottom job at level 1.
#[test]
fn with_no_run_the_merge_count_makes_the_run() {
    let job = plan(&set(0, 8), &by_files(20, 8), 0).unwrap();
    assert_eq!((job.level, job.inputs.len()), (1, 8));
    assert!(job.bottom);
    assert!(plan(&set(0, 7), &by_files(20, 8), 0).is_none());
}

/// The job carries the horizon it was planned at.
#[test]
fn the_job_carries_its_horizon() {
    let job = plan(&set(0, 2), &by_files(20, 2), 77).unwrap();
    assert_eq!(job.horizon, 77);
}

/// Without a run the bytes of L0 are no share of anything: only its files count.
#[test]
fn without_a_run_the_ratio_asks_for_nothing() {
    let policy = Policy {
        l0_ratio_pct: 1,
        ..by_files(20, 8)
    };
    assert!(plan(&set(0, 3), &policy, 0).is_none());
}

/// A job takes the oldest file at least, whatever the bound.
#[test]
fn the_oldest_file_is_always_taken() {
    let job = plan(&set(0, 3), &by_files(0, 8), 0).unwrap();
    assert_eq!(job.inputs.iter().map(|e| e.seq).collect::<Vec<_>>(), [2]);
}

/// The files of one freeze or one merge share a seq: merging them alone gives the same again, so
/// it is done only where the policy asks for a merge at a single file.
#[test]
fn files_of_one_seq_are_not_merged_alone() {
    let keys = TestKeys::new();
    let mut store = Store {
        next_id: 1_000,
        ..Store::default()
    };
    let mut s = set(2_000, 0);
    for ts in [5_001, 5_002] {
        let row = vec![(ts, Op::Put(key(1, 0, 0), vec![1; 10]))];
        store.fold(&mut s, &row, 9, &keys);
    }
    assert!(plan(&s, &by_files(20, 2), 0).is_none());
    let job = plan(&s, &by_files(20, 1), 0).unwrap();
    assert_eq!((job.level, job.inputs.len(), job.seq), (0, 2, 9));
}
