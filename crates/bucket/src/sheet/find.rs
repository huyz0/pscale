//! Where keys are in a sheet: one, or many of several sheets at a time, whose memory is asked for
//! step by step.

use std::cmp::Ordering;
use std::ops::Bound;

use pscale_sst::block::prefetch;

use super::{LINE, STEP, Sheet, head};

/// How far the search of a key has come.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Aim {
    head: u64,
    /// The rows that it may be: first all of a part, then those with its head.
    from: u32,
    to: u32,
}

impl Sheet {
    /// How `key` begins against what all keys begin with.
    #[inline]
    fn beside(&self, key: &[u8]) -> Ordering {
        key[..key.len().min(self.skip)].cmp(&self.first()[..self.skip])
    }

    /// Whether `key` begins with what all keys here begin with. If not, it is none of them.
    #[inline]
    pub(crate) fn is_like(&self, key: &[u8]) -> bool {
        self.beside(key).is_eq()
    }

    /// The part of the heads that `key`'s is in, which [is like](Sheet::is_like) those here.
    #[inline]
    pub(crate) fn aim(&self, key: &[u8]) -> Aim {
        let head = head(key, self.skip);
        // The part that the first such head may be in, or that ends before it.
        let part = self.upper.partition_point(|h| *h < head).saturating_sub(1) * STEP;
        let (from, to) = (part, self.len().min(part + STEP));
        prefetch(self.heads.get(from));
        prefetch(self.heads.get(from + STEP / 2));
        let (from, to) = (from as u32, to as u32);
        Aim { head, from, to }
    }

    /// The rows with its head: those before are below the key, those after above.
    #[inline]
    pub(crate) fn close(&self, aim: &mut Aim) {
        let head = aim.head;
        let part = &self.heads[aim.from as usize..];
        let len = (aim.to - aim.from) as usize;
        // All of them: they are few, and nothing is guessed.
        let below = part[..len].iter().filter(|h| **h < head).count();
        let heads = &part[below..];
        let equal = match heads.get(1) {
            Some(next) if *next == head => heads.partition_point(|h| *h == head),
            _ => usize::from(heads.first() == Some(&head)),
        };
        aim.from += below as u32;
        aim.to = aim.from + equal as u32;
        prefetch(self.at.get(aim.from as usize));
    }

    /// Asks for the row that it is as a rule.
    #[inline]
    pub(crate) fn ask(&self, aim: &Aim) {
        if aim.from < aim.to {
            let at = self.at[aim.from as usize] as usize;
            prefetch(self.bytes.get(at));
            prefetch(self.bytes.get(at + LINE));
        }
    }

    /// Where the row under `key` is, or else where it would be.
    #[inline]
    pub(crate) fn hit(&self, key: &[u8], aim: &Aim) -> Result<usize, usize> {
        // Nearly always one, or none.
        let (mut lo, mut hi) = (aim.from as usize, aim.to as usize);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.row(mid).0.cmp(key) {
                Ordering::Less => lo = mid + 1,
                Ordering::Equal => return Ok(mid),
                Ordering::Greater => hi = mid,
            }
        }
        Err(lo)
    }

    /// Where the row under `key` is, or else where it would be.
    #[inline]
    pub fn search(&self, key: &[u8]) -> Result<usize, usize> {
        match self.beside(key) {
            Ordering::Less => return Err(0),
            Ordering::Greater => return Err(self.len()),
            Ordering::Equal => {}
        }
        let mut aim = self.aim(key);
        self.close(&mut aim);
        self.hit(key, &aim)
    }

    /// The rows inside a range of keys: from which up to which.
    pub fn within(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> (usize, usize) {
        let edge = |key: &[u8], past: bool| match self.search(key) {
            Ok(i) => i + usize::from(past),
            Err(i) => i,
        };
        let from = match start {
            Bound::Included(k) => edge(k, false),
            Bound::Excluded(k) => edge(k, true),
            Bound::Unbounded => 0,
        };
        let to = match end {
            Bound::Included(k) => edge(k, true),
            Bound::Excluded(k) => edge(k, false),
            Bound::Unbounded => self.len(),
        };
        (from, to.max(from))
    }
}
