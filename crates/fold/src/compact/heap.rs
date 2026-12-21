//! The k-way merge's order: a binary min-heap of input indices by (key ascending, timestamp
//! descending, input index ascending). It holds indices only; the heads live in the inputs, so
//! a step allocates nothing.

use pscale_sst::entry::cmp_entry;
use std::cmp::Ordering;

/// Something with a head to order by.
pub(crate) trait Head {
    /// The key and timestamp it is on.
    fn head(&self) -> (&[u8], u64);
}

fn less<H: Head>(items: &[H], a: usize, b: usize) -> bool {
    let (ka, ta) = items[a].head();
    let (kb, tb) = items[b].head();
    cmp_entry(ka, ta, kb, tb).then(a.cmp(&b)) == Ordering::Less
}

/// The heap of live inputs.
#[derive(Debug, Default)]
pub(crate) struct Heap {
    idx: Vec<usize>,
}

impl Heap {
    /// A heap of the inputs `live` names.
    pub(crate) fn new<H: Head>(items: &[H], live: impl Iterator<Item = usize>) -> Self {
        let mut h = Heap {
            idx: live.collect(),
        };
        for i in (0..h.idx.len() / 2).rev() {
            h.sift_down(items, i);
        }
        h
    }

    /// The input with the smallest head.
    pub(crate) fn top(&self) -> Option<usize> {
        self.idx.first().copied()
    }

    /// Restores the order after the top input moved on (`live`) or ran out.
    pub(crate) fn update_top<H: Head>(&mut self, items: &[H], live: bool) {
        if !live {
            let last = self.idx.pop().expect("a top to remove");
            if self.idx.is_empty() {
                return;
            }
            self.idx[0] = last;
        }
        self.sift_down(items, 0);
    }

    fn sift_down<H: Head>(&mut self, items: &[H], mut i: usize) {
        let n = self.idx.len();
        loop {
            let l = 2 * i + 1;
            if l >= n {
                return;
            }
            let r = l + 1;
            let c = if r < n && less(items, self.idx[r], self.idx[l]) {
                r
            } else {
                l
            };
            if !less(items, self.idx[c], self.idx[i]) {
                return;
            }
            self.idx.swap(i, c);
            i = c;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    struct Run {
        items: Vec<(Vec<u8>, u64)>,
        at: usize,
    }

    impl Head for Run {
        fn head(&self) -> (&[u8], u64) {
            let (k, t) = &self.items[self.at];
            (k, *t)
        }
    }

    proptest! {
        /// Merging sorted runs through the heap gives their entries in entry order, ties by
        /// run index.
        #[test]
        fn merges_sorted_runs_in_entry_order(
            runs in proptest::collection::vec(
                proptest::collection::vec((0u8..6, 0u64..5), 1..20), 1..8)
        ) {
            let mut runs: Vec<Run> = runs
                .into_iter()
                .map(|r| {
                    let mut items: Vec<(Vec<u8>, u64)> =
                        r.into_iter().map(|(k, t)| (vec![k], t)).collect();
                    items.sort_by(|a, b| cmp_entry(&a.0, a.1, &b.0, b.1));
                    Run { items, at: 0 }
                })
                .collect();
            let mut want: Vec<(Vec<u8>, u64, usize)> = runs
                .iter()
                .enumerate()
                .flat_map(|(i, r)| r.items.iter().map(move |(k, t)| (k.clone(), *t, i)))
                .collect();
            want.sort_by(|a, b| cmp_entry(&a.0, a.1, &b.0, b.1).then(a.2.cmp(&b.2)));
            let mut heap = Heap::new(&runs, 0..runs.len());
            let mut got = Vec::new();
            while let Some(i) = heap.top() {
                let (k, t) = runs[i].head();
                got.push((k.to_vec(), t, i));
                runs[i].at += 1;
                let live = runs[i].at < runs[i].items.len();
                heap.update_top(&runs, live);
            }
            prop_assert_eq!(got, want);
        }
    }
}
