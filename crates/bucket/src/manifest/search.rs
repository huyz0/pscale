//! What a manifest says of the search indexes over its bucket's rows (decision OQ-78): their set,
//! which this crate does not read, and beside it which packs it names and which are to be deleted.
//!
//! `packs count u32 | id u128* | retired count u32 | (id u128, at u64)* | set len u32 | set`.

use std::collections::BTreeSet;

use bytes::Bytes;

use super::{MAX_RETIRED, Reader, Retired};

/// The longest set.
pub const MAX_SET: usize = 4 << 20;
/// The most packs a set names: few enough that all can wait to be deleted beside others.
pub const MAX_PACKS: usize = 10_000;
/// The most bytes all this takes.
pub(super) const MAX_BYTES: usize = MAX_SET + 16 * MAX_PACKS + 24 * MAX_RETIRED + 12;

/// The search indexes of a bucket that has some, or had.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Search {
    /// The set of the indexes, as their crate encodes it.
    pub set: Bytes,
    /// The packs it names, in rising order.
    pub packs: Vec<u128>,
    /// Packs to delete.
    pub retired: Vec<Retired>,
}

impl Search {
    pub(super) fn is_too_large(&self) -> bool {
        self.set.len() > MAX_SET || self.packs.len() > MAX_PACKS || self.retired.len() > MAX_RETIRED
    }

    /// The first pack named that is on its way to deletion, or was in `old`.
    pub(super) fn retired_pack(&self, old: Option<&Search>) -> Option<u128> {
        let old = old.map_or(&[][..], |o| &o.retired);
        // Whatever the order of the packs is: what is deleted must not rest on it.
        let retired: BTreeSet<u128> = old.iter().chain(&self.retired).map(|r| r.id).collect();
        self.packs.iter().copied().find(|id| retired.contains(id))
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.packs.len() as u32).to_be_bytes());
        for id in &self.packs {
            out.extend_from_slice(&id.to_be_bytes());
        }
        out.extend_from_slice(&(self.retired.len() as u32).to_be_bytes());
        for r in &self.retired {
            out.extend_from_slice(&r.id.to_be_bytes());
            out.extend_from_slice(&r.at.to_be_bytes());
        }
        out.extend_from_slice(&(self.set.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.set);
    }

    pub(super) fn decode(r: &mut Reader<'_>) -> Option<Self> {
        let mut s = Search::default();
        for _ in 0..r.u32()? {
            s.packs.push(u128::from_be_bytes(r.take()?));
        }
        for _ in 0..r.u32()? {
            s.retired.push(Retired {
                id: u128::from_be_bytes(r.take()?),
                at: r.u64()?,
            });
        }
        let len = r.u32()? as usize;
        let (set, rest) = r.0.split_at_checked(len)?;
        r.0 = rest;
        s.set = Bytes::copy_from_slice(set);
        Some(s)
    }
}
