//! Picking a job (decision OQ-34's tiered L0, OQ-54's bottom): a pooled bucket is L0 plus one
//! sorted run, so a job merges L0 into L0, or L0 with the run files it overlaps into the run.

use super::Job;
use pscale_sst::entry::KeyRange;
use pscale_sst::manifest::{SstEntry, SstSet, sorted_files};

/// When to compact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// L0 goes into the run once its bytes reach this percentage of the run bytes it overlaps.
    pub l0_ratio_pct: u64,
    /// L0 goes into the run at this many files ([`l0_files`]) whatever its bytes (NFR-O9 throttles writes at
    /// 20).
    pub l0_files_max: usize,
    /// L0 merges into one L0 at this many files; with no run yet, it makes the run instead.
    pub l0_merge_files: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            l0_ratio_pct: 10,
            l0_files_max: 20,
            l0_merge_files: 8,
        }
    }
}

/// L0's files as a read sees them: those one compaction wrote side by side count as one.
pub fn l0_files(set: &SstSet) -> usize {
    let l0: Vec<&SstEntry> = set.ssts.iter().filter(|e| e.level == 0).collect();
    sorted_files(&l0, &KeyRange::all()).len()
}

/// The smallest range holding every entry's bounds.
pub(super) fn hull<'a>(entries: impl Iterator<Item = &'a SstEntry>) -> KeyRange {
    let mut out: Option<KeyRange> = None;
    for e in entries {
        let b = e.clip.bounds();
        out = Some(match out {
            None => b,
            Some(o) => KeyRange {
                start: o.start.min(b.start),
                end: match (o.end, b.end) {
                    (Some(x), Some(y)) => Some(x.max(y)),
                    _ => None,
                },
            },
        });
    }
    out.unwrap_or_default()
}

/// The job `policy` calls for now, at `horizon`, or none.
pub fn plan(set: &SstSet, policy: &Policy, horizon: u64) -> Option<Job> {
    let mut l0: Vec<&SstEntry> = set.ssts.iter().filter(|e| e.level == 0).collect();
    if l0.is_empty() {
        return None;
    }
    l0.sort_by_key(|e| e.seq);
    // The oldest `l0_files_max` files at most, a contiguous run of seq: a job's inputs, and so
    // its memory (`Options::window` × `Options::max_blocks` blocks an input), stay bounded
    // however far L0 falls behind.
    let mut files = 0;
    let mut seqs = 0;
    let mut take = 0;
    for one in l0.chunk_by(|a, b| a.seq == b.seq) {
        let more = sorted_files(one, &KeyRange::all()).len();
        if seqs > 0 && files + more > policy.l0_files_max {
            break;
        }
        (files, seqs, take) = (files + more, seqs + 1, take + one.len());
    }
    l0.truncate(take);
    let l0_range = hull(l0.iter().copied());
    let run: Vec<&SstEntry> = set
        .ssts
        .iter()
        .filter(|e| e.level > 0 && e.touches(&l0_range))
        .collect();
    let bytes = |es: &[&SstEntry]| es.iter().map(|e| e.meta.object_len).sum::<u64>();
    let (l0_bytes, run_bytes) = (bytes(&l0), bytes(&run));
    let into_run = files >= policy.l0_files_max
        || (run_bytes > 0 && l0_bytes * 100 >= policy.l0_ratio_pct * run_bytes)
        || (run_bytes == 0 && files >= policy.l0_merge_files);
    let (inputs, level, seq): (Vec<&SstEntry>, u8, u64) = if into_run {
        let level = run.iter().map(|e| e.level).min().unwrap_or(1);
        (l0.iter().chain(&run).copied().collect(), level, 0)
    } else if files >= policy.l0_merge_files && (seqs > 1 || policy.l0_merge_files < 2) {
        let seq = l0.last().map_or(0, |e| e.seq);
        (l0.clone(), 0, seq)
    } else {
        return None;
    };
    let range = hull(inputs.iter().copied());
    let bottom = set
        .ssts
        .iter()
        .filter(|e| e.touches(&range))
        .all(|e| inputs.contains(&e));
    Some(Job {
        inputs: inputs.into_iter().cloned().collect(),
        range,
        horizon,
        bottom,
        level,
        seq,
    })
}
