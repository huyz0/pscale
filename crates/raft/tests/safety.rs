//! AC-1: Raft's safety properties under random schedules of loss, duplication, reordering,
//! partitions and crash-restarts that keep only persisted state.

mod common;

use common::{Cluster, Faults};

const SEEDS: u64 = 1_000;

fn sweep(voters: u64, seeds: std::ops::Range<u64>, events: usize) -> (usize, u64) {
    let mut acked = 0;
    let mut proposals = 0;
    for seed in seeds {
        let mut c = Cluster::new(voters, seed, Faults::all());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            c.run(events);
            c.settle();
        }));
        if let Err(e) = r {
            let why = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            panic!("voters {voters} seed {seed}: {why}");
        }
        acked += c.acked.len();
        proposals += c.proposals;
    }
    (acked, proposals)
}

#[test]
fn three_voters_stay_safe_across_seeds() {
    let (acked, _) = sweep(3, 0..SEEDS, 3_000);
    assert!(acked > SEEDS as usize * 20, "the runs commit: {acked}");
}

#[test]
fn logs_that_lose_their_first_entries_stay_safe_across_seeds() {
    let (mut acked, mut resets) = (0, 0);
    for seed in 0..SEEDS {
        let mut c = Cluster::new(3, seed, Faults::purging());
        c.run(3_000);
        c.settle();
        (acked, resets) = (acked + c.acked.len(), resets + c.resets);
    }
    assert!(acked > SEEDS as usize * 20, "the runs commit: {acked}");
    assert!(resets > SEEDS as usize / 10, "nodes begin anew: {resets}");
}

#[test]
fn six_voters_stay_safe_across_seeds() {
    let (acked, _) = sweep(6, 0..SEEDS, 3_000);
    assert!(acked > SEEDS as usize * 20, "the runs commit: {acked}");
}

/// Appends of one entry each, so a follower can match an old-term entry before the new
/// leader's own: the shape of the Raft paper's figure 8.
fn one_entry_appends(id: u64) -> pscale_raft::Config {
    let mut c = common::default_cfg(id);
    c.max_append_bytes = 1;
    c
}

#[test]
fn five_voters_with_one_entry_appends_stay_safe() {
    for seed in 0..SEEDS {
        let mut c = Cluster::with_cfg(5, seed, Faults::all(), one_entry_appends);
        c.run(3_000);
        c.settle();
    }
}

#[test]
#[ignore = "a long sweep, run by hand: cargo test --release -p pscale-raft --test safety -- --ignored"]
fn long_sweep_of_10000_seeds() {
    sweep(3, 0..10_000, 5_000);
    sweep(6, 0..10_000, 5_000);
}
