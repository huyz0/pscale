//! The first match of every left row of a batch, found for all of them step by step: each step is a
//! short loop over the rows, whose reads of a large table the processor makes side by side, where
//! one row after another would wait for each of them.

use super::keys::KeyCol;
use super::{Build, Join, NONE};
use crate::batch::Batch;
use crate::ops::hash;

/// The rows still looking, reused from batch to batch.
#[derive(Default)]
pub(super) struct Seek {
    /// Past the last candidate of each left row.
    ends: Vec<u32>,
    /// Those with a candidate left to look at.
    open: Vec<u32>,
    /// Those whose candidate has their hash, with the number of the left and of the right row.
    same: Vec<u32>,
    left: Vec<u32>,
    right: Vec<u32>,
    equal: Vec<bool>,
}

impl Seek {
    /// Puts into `found`, for each of `rows`, the position of the first right row with its keys, or
    /// [`NONE`].
    pub(super) fn first(
        &mut self,
        b: &Build,
        (probe, keys): (&Batch, &[KeyCol]),
        rows: &[u32],
        hashes: &[u64],
        found: &mut Vec<u32>,
    ) {
        let slots = b.starts.len() - 2;
        let slot = |h: &u64| *h as usize & slots;
        found.clear();
        found.extend(hashes.iter().map(|h| b.starts[slot(h)]));
        self.ends.clear();
        self.ends
            .extend(hashes.iter().map(|h| b.starts[slot(h) + 1]));
        self.open.clear();
        for (i, (at, end)) in found.iter_mut().zip(&self.ends).enumerate() {
            match *at < *end {
                true => self.open.push(i as u32),
                false => *at = NONE,
            }
        }
        while !self.open.is_empty() {
            self.same.clear();
            self.same.extend_from_slice(&self.open);
            self.same.retain(|&i| {
                let i = i as usize;
                b.hashes[found[i] as usize] == hashes[i]
            });
            self.left.clear();
            self.left
                .extend(self.same.iter().map(|&i| rows[i as usize]));
            self.right.clear();
            let positions = self.same.iter().map(|&i| found[i as usize]);
            self.right.extend(positions.map(|p| b.order[p as usize]));
            self.equal.clear();
            self.equal.resize(self.same.len(), true);
            for (k, right) in keys.iter().zip(&b.keys) {
                let k = k.of(probe);
                hash::eq_rows(k, &self.left, right, &self.right, &mut self.equal);
            }
            // The others go on to their next candidate.
            let mut hits = self
                .same
                .iter()
                .zip(&self.equal)
                .filter(|(_, e)| **e)
                .map(|(i, _)| *i)
                .peekable();
            self.open.retain(|&i| {
                if hits.next_if_eq(&i).is_some() {
                    return false;
                }
                let at = &mut found[i as usize];
                *at += 1;
                let more = *at < self.ends[i as usize];
                if !more {
                    *at = NONE;
                }
                more
            });
        }
    }
}

impl Join {
    /// Finds the first candidate of each left row, for a hash join the first with its keys.
    pub(super) fn seek(&mut self) {
        if self.right_keys.is_empty() {
            let first = if self.build.rows > 0 { 0 } else { NONE };
            self.tried.clear();
            self.tried.resize(self.rows.len(), first);
            return;
        }
        self.seek.first(
            &self.build,
            (&self.probe, &self.pkeys),
            &self.rows,
            &self.phashes,
            &mut self.tried,
        );
    }
}
