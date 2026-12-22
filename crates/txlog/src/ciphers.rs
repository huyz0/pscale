//! The ciphers a node keeps between log entries.

use std::collections::BTreeMap;

use pscale_crypto::{Key, LOG_RUN, log_key};
use pscale_raft::{Index, Term};

use crate::seal::{Ciphers, SealError};

/// Databases in one generation of the kept ciphers.
const GENERATION: usize = 1024;

/// A cipher, and what its key was derived from.
struct Cached<A> {
    dek: Key,
    /// The group, the term and the run of the entry.
    place: (u64, Term, Index),
    aead: A,
}

/// The last cipher of each database, over all groups of the node: two generations of at most
/// [`GENERATION`] each. A full younger one becomes the older, whose unused ciphers are dropped.
pub(crate) struct Kept<A> {
    young: BTreeMap<u64, Cached<A>>,
    old: BTreeMap<u64, Cached<A>>,
}

impl<A> Kept<A> {
    pub(crate) fn new() -> Self {
        Self {
            young: BTreeMap::new(),
            old: BTreeMap::new(),
        }
    }

    /// Drops the cipher of `db` and its DEK, which is zeroed.
    pub(crate) fn forget(&mut self, db: u64) {
        self.young.remove(&db);
        self.old.remove(&db);
    }

    /// The cipher of `db` for an entry. `source` is asked for the DEK each time, so a revoked or
    /// replaced key takes effect at the next entry.
    pub(crate) fn get(
        &mut self,
        source: &mut impl Ciphers<Aead = A>,
        group: u64,
        term: Term,
        index: Index,
        db: u64,
    ) -> Result<&mut A, SealError> {
        let Some(dek) = source.dek(db) else {
            self.forget(db);
            return Err(if source.revoked(db) {
                SealError::Revoked(db)
            } else {
                SealError::NoKey(db)
            });
        };
        let place = (group, term, index / LOG_RUN);
        let fits = |c: &Cached<A>| c.place == place && c.dek == dek;
        if !self.young.get(&db).is_some_and(fits) {
            if self.young.len() >= GENERATION && !self.young.contains_key(&db) {
                self.old = std::mem::take(&mut self.young);
            }
            let c = match self.old.remove(&db) {
                Some(c) if fits(&c) => c,
                _ => {
                    let aead = source.aead(&log_key(&dek, group, term, index));
                    Cached { dek, place, aead }
                }
            };
            self.young.insert(db, c);
        }
        let c = self.young.get_mut(&db).expect("there or just inserted");
        Ok(&mut c.aead)
    }
}
