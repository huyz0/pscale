//! When what reads did in vain is worth a merge (decision OQ-95): once it reaches what the merge costs. Without knowing
//! what is read next, that is at most twice the least one could have paid.

use super::Job;
use super::dead::{Prices, whole};
use super::plan::{Policy, hull, l0_files};
use pscale_bucket::Wasted;
use pscale_sst::manifest::{SstEntry, SstSet};

/// The merge of `set` that `wasted` pays for, or how much more would have to be wasted, in nanoseconds of a
/// core. All files become the run, or, for far less, the new ones become one.
pub fn paid(
    set: &SstSet,
    policy: &Policy,
    prices: &Prices,
    wasted: Wasted,
    horizon: u64,
) -> Result<Job, u64> {
    let missing = |files: &[&SstEntry], wasted: u64| {
        let cost = prices.merge(files.iter().copied()).saturating_mul(1_000);
        u64::try_from(cost)
            .unwrap_or(u64::MAX)
            .saturating_sub(wasted)
    };
    let all: Vec<&SstEntry> = set.ssts.iter().collect();
    let mut more = missing(&all, wasted.whole);
    if more == 0
        && wasted.whole > 0
        && let Some(job) = whole(set, policy.l0_files_max, horizon)
    {
        return Ok(job);
    }
    let new: Vec<&SstEntry> = all.iter().copied().filter(|e| e.level == 0).collect();
    let several = new.iter().any(|e| e.seq != new[0].seq);
    // Without a run they are all files.
    if several && new.len() < all.len() && l0_files(set) <= policy.l0_files_max {
        let missing = missing(&new, wasted.new);
        if missing == 0 && wasted.new > 0 {
            return Ok(Job {
                range: hull(new.iter().copied()),
                horizon,
                bottom: false,
                level: 0,
                seq: new.iter().map(|e| e.seq).max().unwrap_or(0),
                inputs: new.into_iter().cloned().collect(),
            });
        }
        more = more.min(missing);
    }
    Err(more)
}
