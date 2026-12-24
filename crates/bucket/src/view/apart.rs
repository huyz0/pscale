//! Which files may have which of many keys: a file with nothing between two neighbours of them, as most
//! have of a table that grew, needs no filter asked for each.

use std::sync::atomic::{AtomicU32, Ordering};

use pscale_sst::Result;
use pscale_sst::entry::cmp_key;

use super::{Chain, View};

/// Fewer keys that rise are asked for one by one: a look at a file's gap costs some filters.
const RUN: usize = 12;

/// The most runs of keys that a chain is not looked at for after looks that told little.
const PASSED_OVER: u32 = 31;

/// Whether looks at a chain tell enough to be worth it: after one that does not, it is passed over once,
/// then three times, and so on. How many of its rows lie among those of older chains stays much the
/// same for as long as a view lives. A race between threads costs a look more or less.
#[derive(Debug, Default)]
pub(super) struct Worth {
    /// For how many more runs it is passed over.
    left: AtomicU32,
    /// For how many it was the last time.
    last: AtomicU32,
}

impl Worth {
    /// Whether to look for the next run.
    fn look(&self) -> bool {
        let left = self.left.load(Ordering::Relaxed);
        if left > 0 {
            self.left.store(left - 1, Ordering::Relaxed);
        }
        left == 0
    }

    /// A look told that the chain lacks `none` keys.
    fn told(&self, none: usize) {
        let last = self.last.load(Ordering::Relaxed);
        let next = if none < RUN {
            (2 * last + 1).min(PASSED_OVER)
        } else {
            0
        };
        // Not written where nothing changes: other threads read it.
        if next != last {
            self.last.store(next, Ordering::Relaxed);
        }
        if next > 0 {
            self.left.store(next, Ordering::Relaxed);
        }
    }
}

/// What is known of the chains of files for some keys.
pub(super) struct Apart {
    /// For each key a bit for each chain, set if it may have the key; none if all may.
    may: Vec<u64>,
    /// All keys have a row in some chain.
    known: bool,
    chains: usize,
}

impl Apart {
    /// Whether chain `n` may have key `i`.
    pub(super) fn may_have(&self, n: usize, i: usize) -> bool {
        self.may.get(i).is_none_or(|m| m >> n & 1 == 1)
    }

    /// For each of the keys `which`, whether it is in chain `n` if no newer one has it.
    pub(super) fn sure(&self, n: usize, which: &[u32]) -> Vec<bool> {
        if !self.known {
            return Vec::new();
        }
        let sure = |i: &u32| match self.may.get(*i as usize) {
            Some(m) => m >> n == 1,
            None => n + 1 == self.chains,
        };
        which.iter().map(sure).collect()
    }
}

impl Chain {
    /// Whether no file begins behind `first` and up to `last`.
    fn none_begins(&self, first: &[u8], last: &[u8]) -> bool {
        let behind = |key| {
            let is_at = |f: &super::File| cmp_key(&f.extent.start, key).is_le();
            self.files.partition_point(is_at)
        };
        behind(first) == behind(last)
    }
}

impl View {
    /// Which chains may have which of `keys`. Reads nothing. Only for keys `known` to have rows: of
    /// others a filter tells more.
    pub(super) fn apart(&self, keys: &[&[u8]], known: bool) -> Result<Apart> {
        let chains = self.chains.len();
        let mut apart = Apart {
            may: Vec::new(),
            known,
            chains,
        };
        if !known || !(2..=u64::BITS as usize).contains(&chains) || keys.len() < RUN {
            return Ok(apart);
        }
        let all = u64::MAX >> (u64::BITS as usize - chains);
        let mut from = 0;
        for run in keys.chunk_by(|a, b| cmp_key(a, b).is_le()) {
            let at = from;
            from += run.len();
            let [first, .., last] = run else {
                continue;
            };
            if run.len() < RUN {
                continue;
            }
            for (n, c) in self.chains.iter().enumerate() {
                let none = match c.file(first) {
                    Some(f) if f.extent.contains(last) && c.worth.look() => {
                        let Some(none) = self.sst(f).gap(&f.object, run)? else {
                            continue;
                        };
                        c.worth.told(none);
                        none
                    }
                    None if c.none_begins(first, last) => run.len(),
                    _ => continue,
                };
                if none > 0 {
                    apart.may.resize(keys.len(), all);
                    let lacking = &mut apart.may[at..at + none];
                    lacking.iter_mut().for_each(|m| *m &= !(1 << n));
                }
            }
        }
        Ok(apart)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of the next 200 runs are looked at, when each look tells of `none` keys.
    fn looks(w: &Worth, none: usize) -> usize {
        let looks = |_: &usize| {
            let look = w.look();
            if look {
                w.told(none);
            }
            look
        };
        (0..200).filter(looks).count()
    }

    #[test]
    fn a_row_is_sure_where_no_older_file_may_have_it() {
        let apart = |may: &[u64], known| Apart {
            may: may.to_vec(),
            known,
            chains: 3,
        };
        // Key 0 may be in any, 1 in the first two, 2 in the first alone.
        let some = apart(&[0b111, 0b011, 0b001], true);
        assert_eq!(some.sure(0, &[0, 1, 2]), [false, false, true]);
        assert_eq!(some.sure(1, &[0, 1]), [false, true]);
        assert_eq!(some.sure(2, &[0]), [true]);
        assert!(some.may_have(1, 1) && !some.may_have(1, 2) && !some.may_have(2, 1));
        // Nothing told: the oldest has what no newer one has.
        assert_eq!(apart(&[], true).sure(1, &[0]), [false]);
        assert_eq!(apart(&[], true).sure(2, &[0]), [true]);
        assert!(apart(&[], false).sure(2, &[0]).is_empty());
    }

    #[test]
    fn looks_that_tell_little_grow_rare_until_one_tells_much() {
        let w = Worth::default();
        assert_eq!(looks(&w, RUN), 200);
        // After 1, 3, 7, 15 and then 31 runs passed over.
        assert_eq!(looks(&w, RUN - 1), 10);
        // The first that tells much comes within 31 runs, and all of them are looked at again.
        assert!((200 - 31..200).contains(&looks(&w, RUN)));
        assert_eq!(looks(&w, RUN), 200);
    }
}
