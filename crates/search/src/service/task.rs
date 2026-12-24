//! Jobs made of futures, and which segments a merge is of.

use std::ops::Range;

use futures_util::future::BoxFuture;
use pscale_fold::indexes::{Done, Job};

use crate::set::MAX_SEGMENTS;

/// Work as a future, and how many packs it may write.
struct Task {
    packs: u32,
    run: Box<dyn FnOnce(Vec<u128>) -> BoxFuture<'static, Option<Done>> + Send>,
}

impl Job for Task {
    fn packs(&self) -> u32 {
        self.packs
    }

    fn run(self: Box<Self>, names: Vec<u128>) -> BoxFuture<'static, Option<Done>> {
        (self.run)(names)
    }
}

pub(super) fn task(
    packs: u32,
    run: impl FnOnce(Vec<u128>) -> BoxFuture<'static, Option<Done>> + Send + 'static,
) -> Box<dyn Job> {
    let run = Box::new(run);
    Box::new(Task { packs, run })
}

/// All is done, and the set stays as it is.
pub(super) fn nothing() -> Done {
    Done {
        packs: Vec::new(),
        change: None,
        snapshot: false,
    }
}

/// What an open index and a merge take beside what grows with the segments.
const FIXED: u64 = 4 << 20;

/// Which segments of these bytes, and heap while they are open, to merge, if any: `fanout` that lie
/// beside each other and of which none is larger than the others together, so that a row is written
/// again about once each time its segment is `fanout` times as large. Any, once there are so many
/// that a fold could find no room. None that a database with `memory` could never merge.
pub(super) fn choose(
    segments: &[(u64, u64)],
    fanout: usize,
    largest: u64,
    memory: u64,
) -> Option<Range<usize>> {
    let crowded = segments.len() > MAX_SEGMENTS / 2;
    let fanout = fanout.max(2);
    let open: u64 = segments.iter().map(|s| s.1).sum();
    let runs = segments.windows(fanout).enumerate();
    let runs = runs.filter_map(|(at, run)| {
        let (sum, heap): (u64, u64) = run.iter().fold((0, 0), |a, s| (a.0 + s.0, a.1 + s.1));
        let most = run.iter().map(|s| s.0).max().unwrap_or_default();
        // The sources, five times those to merge them, and the result.
        let takes = [FIXED, open, 7 * sum, 4 * heap].iter().sum::<u64>();
        let fits = sum <= largest && takes <= memory;
        (fits && (crowded || most <= sum - most)).then_some((sum, at))
    });
    let (_, at) = runs.min()?;
    Some(at..at + fanout)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: u64 = 1 << 40;

    fn of(sizes: &[u64], fanout: usize, largest: u64, memory: u64) -> Option<Range<usize>> {
        let segments: Vec<_> = sizes.iter().map(|s| (*s, 10)).collect();
        choose(&segments, fanout, largest, memory)
    }

    #[test]
    fn neighbours_of_about_a_size_are_merged_the_smallest_first() {
        assert_eq!(of(&[], 3, ALL, ALL), None);
        assert_eq!(of(&[5, 5], 3, ALL, ALL), None);
        assert_eq!(of(&[90, 80, 70, 9, 8, 7], 3, ALL, ALL), Some(3..6));
        assert_eq!(of(&[90, 8, 7, 90], 3, ALL, ALL), None);
        // As large as the others together is not larger.
        assert_eq!(of(&[90, 15, 8, 7], 3, ALL, ALL), Some(1..4));
        assert_eq!(of(&[90, 16, 8, 7], 3, ALL, ALL), None);
        // One alone is no merge.
        assert_eq!(of(&[4, 4], 0, ALL, ALL), Some(0..2));
        assert_eq!(of(&[8, 8, 8], 3, 24, ALL), Some(0..3));
        assert_eq!(of(&[8, 8, 8], 3, 23, ALL), None);
    }

    #[test]
    fn with_many_segments_any_are_merged() {
        let mut sizes: Vec<u64> = (0..MAX_SEGMENTS as u32 / 2)
            .map(|n| 1 << (n % 40))
            .collect();
        sizes.reverse();
        assert_eq!(of(&sizes, 3, ALL * 4, ALL * 64), None);
        sizes.push(0);
        let some = sizes.len() - 3..sizes.len();
        assert_eq!(of(&sizes, 3, ALL * 4, ALL * 64), Some(some));
    }

    #[test]
    fn what_never_fits_is_not_merged() {
        // Three of 100 bytes and 10 of heap, beside one more that is open.
        let takes = FIXED + 40 + 7 * 300 + 4 * 30;
        let sizes = [1_000, 100, 100, 100];
        assert_eq!(of(&sizes, 3, ALL, takes), Some(1..4));
        assert_eq!(of(&sizes, 3, ALL, takes - 1), None);
    }
}
