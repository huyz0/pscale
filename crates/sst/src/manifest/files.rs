//! A set's SSTs as sorted files: what a reader or a compaction reads one after another.

use super::SstEntry;
use crate::entry::KeyRange;
use std::collections::BTreeMap;

/// Groups ranges into as few chains as a greedy pass finds, each in key order with disjoint
/// ranges: one for a sorted run, more only where ranges overlap (a large database split across
/// SSTs whose span is its whole id range). Returns indices into `extents`.
pub fn chains(extents: &[KeyRange]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..extents.len()).collect();
    order.sort_by(|&a, &b| extents[a].start.cmp(&extents[b].start));
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in order {
        // The first chain whose last range ends at or before this one starts.
        let fits = out.iter_mut().find(|c| {
            let last = *c.last().expect("a chain is never empty");
            extents[last]
                .end
                .as_ref()
                .is_some_and(|end| *end <= extents[i].start)
        });
        match fits {
            Some(c) => c.push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

/// Groups a set's SSTs into sorted files, each a chain ([`chains`]) of one job's outputs: the
/// L0 SSTs of one seq, or the run's. Only what lies in `within` counts. Returns indices into
/// `ssts`, L0's groups first, by seq.
pub fn sorted_files(ssts: &[&SstEntry], within: &KeyRange) -> Vec<Vec<usize>> {
    let mut groups: BTreeMap<(bool, u64), Vec<usize>> = BTreeMap::new();
    for (i, e) in ssts.iter().enumerate() {
        let group = if e.level == 0 {
            (false, e.seq)
        } else {
            (true, 0)
        };
        groups.entry(group).or_default().push(i);
    }
    let split = |g: Vec<usize>| {
        let extents: Vec<KeyRange> = g
            .iter()
            .map(|&i| ssts[i].extent().intersect(within))
            .collect();
        let named = move |c: Vec<usize>| c.into_iter().map(|i| g[i]).collect::<Vec<_>>();
        chains(&extents).into_iter().map(named).collect::<Vec<_>>()
    };
    groups.into_values().flat_map(split).collect()
}
