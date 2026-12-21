//! What the log says about one bucket's files (decision OQ-58): which freezes are folded, how far
//! the log must be kept, and which objects some leader may have written that no manifest is known
//! to name. Every node of the group keeps the same one, from the entries it applies.

use std::collections::VecDeque;

use crate::record::{Installed, sst_id};

/// The objects that may have been written for one freeze or compaction record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    /// The record's log index.
    pub index: u64,
    /// The record's random base.
    pub base: u128,
    /// It is a compaction's.
    pub compaction: bool,
    /// How many SSTs each leader may have written.
    pub outputs: u32,
    /// The terms whose leaders may have written them. A freeze is folded by whichever leads next:
    /// its own term and every later one in the log. A compaction is its own leader's alone.
    pub terms: Vec<u64>,
}

impl Claim {
    /// Every id it covers.
    pub fn ids(&self) -> impl Iterator<Item = u128> + '_ {
        self.terms
            .iter()
            .flat_map(move |&t| (0..self.outputs).map(move |n| sst_id(self.base, t, n)))
    }
}

/// A freeze whose fold no applied install record covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Unfolded {
    freeze: u64,
    /// The log index of the part's oldest commit.
    first: u64,
}

/// One bucket's state in the log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    /// The oldest commit since the last freeze.
    active: Option<u64>,
    unfolded: VecDeque<Unfolded>,
    claims: VecDeque<Claim>,
    folded: u64,
}

impl Ledger {
    /// Nothing logged.
    pub fn new() -> Self {
        Self::default()
    }

    /// The entry at `index` holds a commit to the bucket.
    pub fn commit(&mut self, index: u64) {
        self.active.get_or_insert(index);
    }

    /// The log goes on in `term`: its leader may fold again what is unsettled. Told of every
    /// entry's term, a new leader's own first entry included, before what the entry holds.
    pub fn term(&mut self, term: u64) {
        for c in self.claims.iter_mut().filter(|c| !c.compaction) {
            if c.terms.last() != Some(&term) {
                c.terms.push(term);
            }
        }
    }

    /// A freeze logged at `index` in `term`.
    pub fn freeze(&mut self, index: u64, term: u64, base: u128) {
        if let Some(first) = self.active.take() {
            self.unfolded.push_back(Unfolded {
                freeze: index,
                first,
            });
        }
        self.claim(index, term, base, None);
    }

    /// A compaction of at most `outputs` files logged at `index` in `term`.
    pub fn compact(&mut self, index: u64, term: u64, base: u128, outputs: u32) {
        self.claim(index, term, base, Some(outputs));
    }

    fn claim(&mut self, index: u64, term: u64, base: u128, compaction: Option<u32>) {
        self.claims.push_back(Claim {
            index,
            base,
            compaction: compaction.is_some(),
            outputs: compaction.unwrap_or(1),
            terms: vec![term],
        });
    }

    /// An install record.
    pub fn installed(&mut self, i: &Installed) {
        self.folded = self.folded.max(i.freeze_index);
        self.unfolded.retain(|u| u.freeze > i.freeze_index);
        self.claims.retain(|c| c.index > i.settled);
    }

    /// The newest freeze an applied install record covers; 0 before the first.
    pub fn folded(&self) -> u64 {
        self.folded
    }

    /// The unsettled freezes and compactions, oldest first.
    pub fn claims(&self) -> impl Iterator<Item = &Claim> {
        self.claims.iter()
    }

    /// The lowest index the bucket needs the log from; none if it needs no entry of it.
    pub fn holds(&self) -> Option<u64> {
        let commits = self.unfolded.front().map(|u| u.first).or(self.active);
        let claims = self.claims.front().map(|c| c.index);
        [commits, claims].into_iter().flatten().min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pscale_clock::Timestamp;

    fn installed(freeze_index: u64, settled: u64) -> Installed {
        Installed {
            bucket: 1,
            freeze_index,
            folds: vec![],
            floor: Timestamp::ZERO,
            settled,
            purge: 0,
        }
    }

    #[test]
    fn the_log_is_held_from_the_oldest_unfolded_commit_or_unsettled_record() {
        let mut l = Ledger::new();
        assert_eq!((l.holds(), l.folded()), (None, 0));
        l.commit(3);
        l.commit(4);
        assert_eq!(l.holds(), Some(3));
        l.freeze(6, 1, 60);
        l.commit(7);
        l.freeze(9, 1, 90);
        l.commit(10);
        assert_eq!(l.holds(), Some(3), "a freeze folds nothing");
        // Folded, but another leader's file for it may still be about.
        l.installed(&installed(6, 0));
        assert_eq!((l.holds(), l.folded()), (Some(6), 6));
        l.installed(&installed(6, 6));
        assert_eq!(l.holds(), Some(7));
        l.installed(&installed(9, 9));
        assert_eq!((l.holds(), l.folded()), (Some(10), 9));
        l.compact(12, 1, 120, 2);
        l.freeze(13, 1, 130);
        l.installed(&installed(13, 11));
        assert_eq!(l.holds(), Some(12), "a compaction holds it too");
        l.installed(&installed(13, 13));
        assert_eq!((l.holds(), l.folded()), (None, 13));
        // An older leader's record, repeated, takes nothing back.
        l.installed(&installed(9, 9));
        assert_eq!((l.holds(), l.folded()), (None, 13));
    }

    #[test]
    fn a_freeze_claims_the_files_of_every_term_since_and_a_compaction_its_own() {
        let mut l = Ledger::new();
        l.compact(5, 2, 50, 2);
        l.term(2);
        l.term(4);
        l.freeze(8, 4, 80);
        l.term(4);
        l.term(7);
        let claims: Vec<&Claim> = l.claims().collect();
        assert_eq!(claims[0].terms, [2]);
        assert_eq!(claims[1].terms, [4, 7]);
        let ids: Vec<u128> = claims[0].ids().collect();
        let want = [(2, 0), (2, 1)];
        assert_eq!(ids, want.map(|(t, n)| sst_id(50, t, n)));
        let ids: Vec<u128> = claims[1].ids().collect();
        assert_eq!(ids, [4, 7].map(|t| sst_id(80, t, 0)));
    }
}
