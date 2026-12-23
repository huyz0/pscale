//! The sweeps over a log that is not kept for a node that was away.

use super::{World, sweep};

/// AC-43: the log is not kept for a node that lacks more than a few entries of it: it begins anew.
pub fn sweep_anew(seeds: std::ops::Range<u64>) {
    let n = seeds.end - seeds.start;
    let mut all = sweep(seeds.clone(), World::anew);
    all += sweep(seeds, World::spread_anew);
    assert!(all.resets > n, "few began anew: {all:?}");
}

sweeps! {
    sweep_anew;
    anew_seeds_0_to_19 0
    anew_seeds_20_to_39 1
    anew_seeds_40_to_59 2
    anew_seeds_60_to_79 3
}
