//! Cutting a scan into parts that several threads read.

use std::ops::Bound;

use pscale_bucket::{Fences, KEYS_PER_MARK, Marks};

use crate::merge::range;
use crate::txn::Txn;

/// The keys of memory in a part, about: some milliseconds of a scan. The files are cut into
/// parts of their own size, what one read fetches.
pub const PART_KEYS: usize = 16 * KEYS_PER_MARK;
/// The most parts one scan is cut into: longer ones then.
pub const MAX_PARTS: usize = 4096;

impl Txn {
    /// Keys that cut the scan of `[start, end)` into parts of like size, ascending and inside
    /// the range: a part begins after one and ends with the next. None for a scan that is short,
    /// or that is to be made whole: a serializable transaction's, or one whose files are not
    /// known yet or do not answer.
    pub async fn cuts(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Vec<Vec<u8>> {
        let all = range(start, end);
        if all.is_empty() {
            return Vec::new();
        }
        let mut marks = Marks::default();
        let files = loop {
            let waiting = || self.store.is_asked();
            match self.beside(|e, id| e.shared_marks(id, &all, &mut marks, waiting)) {
                Some((true, files)) => break files,
                // Who waits goes first.
                Some((false, _)) => {}
                None => return Vec::new(),
            }
        };
        let fences = match files {
            // A failure is for the scan to meet, if it still does.
            Some(f) => f.fences(&all).await.unwrap_or_default(),
            None => Fences::default(),
        };
        cuts(marks.keys, fences.keys, fences.most.unwrap_or(MAX_PARTS))
    }
}

/// Of memory's `marks` and the files' `fences`, at most `most` with a whole part between them.
fn cuts(marks: Vec<Vec<u8>>, fences: Vec<Vec<u8>>, most: usize) -> Vec<Vec<u8>> {
    let mut keys: Vec<(Vec<u8>, usize)> = marks.into_iter().map(|k| (k, KEYS_PER_MARK)).collect();
    keys.extend(fences.into_iter().map(|k| (k, PART_KEYS)));
    keys.sort_unstable();
    let all: usize = keys.iter().map(|(_, n)| n).sum();
    let part = PART_KEYS.max(all.div_ceil(most.clamp(1, MAX_PARTS)));
    let mut held = 0;
    keys.retain(|(_, n)| {
        held += n;
        let full = held >= part;
        if full {
            held = 0;
        }
        full
    });
    keys.dedup_by(|a, b| a.0 == b.0);
    keys.into_iter().map(|(k, _)| k).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: impl IntoIterator<Item = u32>) -> Vec<Vec<u8>> {
        n.into_iter().map(|i| i.to_be_bytes().to_vec()).collect()
    }

    #[test]
    fn parts_are_of_like_size_and_not_too_many() {
        let each = (PART_KEYS / KEYS_PER_MARK) as u32;
        assert!(cuts(keys(0..each - 1), Vec::new(), MAX_PARTS).is_empty());
        let got = cuts(keys(1..=4 * each), Vec::new(), MAX_PARTS);
        assert_eq!(got, keys([each, 2 * each, 3 * each, 4 * each]));
        // A fence closes a part by itself; one that is there twice cuts once.
        assert_eq!(cuts(Vec::new(), keys([9, 7, 7]), MAX_PARTS), keys([7, 9]));
        assert_eq!(cuts(keys(1..=3), keys([2]), MAX_PARTS), keys([2]));
        let many = cuts(keys(0..each * 3 * MAX_PARTS as u32), Vec::new(), MAX_PARTS);
        assert_eq!(many.len(), MAX_PARTS);
        assert_eq!(cuts(Vec::new(), keys(1..=9), 3), keys([3, 6, 9]));
        assert_eq!(cuts(Vec::new(), keys(1..=9), 0), keys([9]));
    }
}
