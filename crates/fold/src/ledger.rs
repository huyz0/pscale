//! What the log says about one bucket's files (decision OQ-58): which freezes are folded, how far
//! the log must be kept, and which objects some leader may have written that no manifest is known
//! to name. Every node of the group keeps the same one, from the entries it applies.

use std::collections::VecDeque;

use pscale_bucket::Manifest;
use pscale_bucket::manifest::ManifestError;

use crate::record::{Installed, pack_id, sst_id};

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
    /// Every SST it covers.
    pub fn ids(&self) -> impl Iterator<Item = u128> + '_ {
        self.each(sst_id)
    }

    /// Every pack of search segments it covers, in a bucket with search indexes: as many as SSTs.
    /// The log does not say which of the two a job wrote.
    pub fn packs(&self) -> impl Iterator<Item = u128> + '_ {
        self.each(pack_id)
    }

    fn each(&self, id: fn(u128, u64, u32) -> u128) -> impl Iterator<Item = u128> + '_ {
        self.terms
            .iter()
            .flat_map(move |&t| (0..self.outputs).map(move |n| id(self.base, t, n)))
    }
}

/// What the log says of a bucket's folds, to hold its manifest against.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Logged {
    /// The log begins here. What it held before was let go: that includes the install records of
    /// a bucket that is idle since.
    pub from: u64,
    /// The newest freeze an applied install record covers.
    pub folded: u64,
    /// The records not settled.
    pub claims: Vec<Claim>,
}

impl Logged {
    /// Nothing is known of the log: every manifest passes.
    pub fn unheard() -> Self {
        Logged {
            from: u64::MAX,
            ..Self::default()
        }
    }

    /// Refuses a manifest without the freeze `folded`: the group dropped its memory for one that
    /// had it. And one with a later fold that no freeze in the log claims: it was written from
    /// another log, whose rows are not this one's though their indexes meet.
    pub fn check(&self, m: Option<&Manifest>) -> Result<(), ManifestError> {
        let freeze_index = m.map_or(0, |m| m.freeze_index);
        if freeze_index < self.folded {
            return Err(ManifestError::Regressed);
        }
        // What it says of the folds up to here, if anything, is that they are the group's.
        let known = self.folded.max(self.from.saturating_sub(1));
        let mut last = known;
        for f in m.map_or(&[][..], |m| &m.folds) {
            if f.freeze_index <= known {
                continue;
            }
            let mut claims = self.claims.iter().filter(|c| c.index == f.freeze_index);
            if !claims.any(|c| !c.compaction && c.ids().any(|id| id == f.id)) {
                return Err(ManifestError::Foreign);
            }
            last = last.max(f.freeze_index);
        }
        if freeze_index > last {
            return Err(ManifestError::Foreign);
        }
        Ok(())
    }
}

/// A freeze whose fold no applied install record covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Unfolded {
    freeze: u64,
    /// The lowest log index one of its commits is in.
    first: u64,
}

/// One bucket's state in the log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    /// The lowest log index of the commits applied since the last freeze.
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

    /// The entry at `index` holds the writes of a commit to the bucket. A prepared transaction's
    /// come when its outcome is applied, and are in its prepare: indexes do not grow then.
    pub fn commit(&mut self, index: u64) {
        self.active = Some(self.active.map_or(index, |first| first.min(index)));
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

    /// The first log index the bucket needs once its files hold the freeze at `freeze_index`.
    pub fn needs_after(&self, freeze_index: u64) -> Option<u64> {
        let later = self.unfolded.iter().filter(|u| u.freeze > freeze_index);
        later.map(|u| u.first).chain(self.active).min()
    }

    /// The newest freeze an applied install record covers; 0 before the first.
    pub fn folded(&self) -> u64 {
        self.folded
    }

    /// What a manifest is held against, on a node whose log begins at `from`.
    pub fn known(&self, from: u64) -> Logged {
        Logged {
            from,
            folded: self.folded,
            claims: self.claims.iter().cloned().collect(),
        }
    }

    /// The unsettled freezes and compactions, oldest first.
    pub fn claims(&self) -> impl Iterator<Item = &Claim> {
        self.claims.iter()
    }

    /// The lowest index the bucket needs the log from; none if it needs no entry of it.
    pub fn holds(&self) -> Option<u64> {
        let commits = self.unfolded.iter().map(|u| u.first).chain(self.active);
        let claims = self.claims.front().map(|c| c.index);
        commits.chain(claims).min()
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
            needs: u64::MAX,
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
    fn an_outcome_holds_the_log_from_its_prepare() {
        let mut l = Ledger::new();
        l.commit(5);
        // Prepared at 3, before what is already here.
        l.commit(3);
        assert_eq!(l.holds(), Some(3));
        l.freeze(6, 1, 60);
        // Prepared at 2: the later part holds the log from further back than the earlier.
        l.commit(8);
        l.commit(2);
        assert_eq!(l.holds(), Some(2));
        l.freeze(9, 1, 90);
        assert_eq!(l.holds(), Some(2));
        assert_eq!(
            [0, 6, 9].map(|i| l.needs_after(i)),
            [Some(2), Some(2), None]
        );
        l.commit(10);
        assert_eq!(l.needs_after(9), Some(10));
        l.active = None;
        l.installed(&installed(6, 6));
        assert_eq!(l.holds(), Some(2), "its own part is not folded");
        l.installed(&installed(9, 9));
        assert_eq!(l.holds(), None);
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

    #[test]
    fn a_manifest_holds_the_log_s_folds_and_no_others() {
        let mut l = Ledger::new();
        l.freeze(6, 1, 60);
        l.installed(&installed(6, 6));
        l.compact(7, 1, 70, 2);
        l.freeze(9, 1, 90);
        l.term(2);
        l.freeze(12, 2, 120);
        let m = |freeze_index, folds: &[(u64, u128)]| Manifest {
            freeze_index,
            folds: folds
                .iter()
                .map(|&(freeze_index, id)| pscale_bucket::Fold {
                    freeze_index,
                    id,
                    digest: [0; 32],
                })
                .collect(),
            ..Manifest::default()
        };
        let check = |m: &Manifest| l.known(1).check(Some(m)).map_err(|e| e.to_string());
        let (nine, twelve) = ((9, sst_id(90, 1, 0)), (12, sst_id(120, 2, 0)));
        // As the group knows it, or ahead by folds of its own freezes in any of their terms. A
        // fold that is installed may be named still.
        for ok in [
            m(6, &[]),
            m(6, &[(6, 1)]),
            m(9, &[(6, 1), nine]),
            m(9, &[(9, sst_id(90, 2, 0))]),
            m(12, &[nine, twelve]),
        ] {
            assert_eq!(check(&ok), Ok(()), "{ok:?}");
        }
        let foreign = ManifestError::Foreign.to_string();
        for bad in [
            m(8, &[]),
            m(12, &[nine]),
            m(9, &[(9, sst_id(91, 1, 0))]),
            m(9, &[(9, sst_id(90, 3, 0))]),
            m(7, &[(7, sst_id(70, 1, 0))]),
            m(12, &[(9, 1), twelve]),
        ] {
            assert_eq!(check(&bad), Err(foreign.clone()), "{bad:?}");
        }
        let regressed = ManifestError::Regressed.to_string();
        assert_eq!(check(&m(5, &[])), Err(regressed.clone()));
        let none = l.known(1).check(None).map_err(|e| e.to_string());
        assert_eq!(none, Err(regressed));
        assert!(Logged::default().check(None).is_ok());
        assert!(Logged::unheard().check(Some(&m(8, &[]))).is_ok());
        // The log up to 8 was let go, with the bucket's install records: what it held was the
        // group's. A fold at an index it does hold is judged as ever.
        let l = Ledger::new().known(9);
        assert!(l.check(Some(&m(8, &[(8, 1)]))).is_ok());
        assert!(l.check(Some(&m(9, &[(9, 1)]))).is_err());
        assert!(l.check(Some(&m(9, &[]))).is_err());
    }
}
