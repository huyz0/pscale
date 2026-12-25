//! About how many keys a bucket has in a range, and how many bytes they take.

use std::ops::Bound;

use futures_util::future::try_join_all;
use pscale_sst::{Counted, KeyRange, Result};

use crate::view::{Chain, File};
use crate::{KEYS_PER_MARK, Memtable, Parts, View};

/// The bytes an entry is taken to have where none was counted.
const ENTRY: f64 = 128.0;
/// A range with fewer marks than this in memory has all its keys looked at for their bytes.
const FEW_MARKS: usize = 8;
/// Of one with more, as many keys behind each of so many marks.
const LOOKS: usize = 32;
const LOOKED: usize = 128;

impl Memtable {
    /// About how many keys it has in a range, from its marks: with none at all, half of the few it has.
    fn marked(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> usize {
        let marks = self.marks(start, end).count();
        match self.versions() {
            few if few < KEYS_PER_MARK => few / 2,
            _ => marks * KEYS_PER_MARK,
        }
    }

    /// The bytes of the keys and values it has in a range: those of few, and of many as long as those
    /// behind some of its marks.
    fn takes(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> u64 {
        let marks: Vec<&[u8]> = self.marks(start, end).collect(); // ALLOC: one of 1,021 keys
        if marks.len() < FEW_MARKS {
            return self.weighs(start, end, usize::MAX).1;
        }
        let (mut keys, mut bytes) = (0, 0);
        for from in marks.iter().step_by(marks.len().div_ceil(LOOKS)) {
            let (k, b) = self.weighs(Bound::Included(from), end, LOOKED);
            (keys, bytes) = (keys + k, bytes + b);
        }
        let all = marks.len() * KEYS_PER_MARK;
        (u128::from(bytes) * all as u128 / keys.max(1) as u128) as u64
    }

    /// How many of the first `most` keys of a range there are, and their bytes.
    fn weighs(&self, start: Bound<&[u8]>, end: Bound<&[u8]>, most: usize) -> (usize, u64) {
        let (mut keys, mut bytes) = (0, 0);
        for (key, versions) in self.chains(start, end).take(most) {
            let each = versions.map(|v| key.len() + v.value.map_or(0, <[u8]>::len));
            bytes += each.sum::<usize>() as u64;
            keys += 1;
        }
        (keys, bytes)
    }
}

impl Parts {
    /// About how many keys memory has in a range; a key that several parts have counts in each.
    pub fn count(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> usize {
        let frozen = self.frozen().iter().map(|f| f.table());
        let all = frozen.chain([self.active()]);
        all.map(|t| t.marked(start, end)).sum()
    }

    /// About how many bytes of keys and values memory has in a range, each version for itself.
    pub fn takes(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> u64 {
        let frozen = self.frozen().iter().map(|f| f.table());
        let all = frozen.chain([self.active()]);
        all.map(|t| t.takes(start, end)).sum()
    }
}

impl View {
    /// About how many entries the files have in `range` ([`pscale_sst::Sst::count`]), and in how many
    /// bytes; a key that several files have counts in each. Of each chain the first and the last file
    /// that the range meets are asked, all at once; those between are taken to have entries as long
    /// as theirs.
    pub async fn count(&self, range: &KeyRange) -> Result<Counted> {
        let each = self.chains().iter().map(|c| self.count_in(c, range));
        Ok(sum(try_join_all(each).await?))
    }

    async fn count_in(&self, chain: &Chain, range: &KeyRange) -> Result<Counted> {
        let meets = |f: &&File| !range.intersect(&f.extent).is_empty();
        let files: Vec<&File> = chain.files.iter().filter(meets).collect();
        let (edges, between) = match files.as_slice() {
            [first, between @ .., last] => (vec![*first, *last], between),
            few => (few.to_vec(), &[][..]),
        };
        let counted = edges.into_iter().map(|f| async move {
            let part = range.intersect(&f.extent);
            self.sst(f).count(&f.object, &part).await
        });
        let all = sum(try_join_all(counted).await?);
        let between: u64 = between.iter().map(|f| self.sst(f).holds(range)).sum();
        let each = if all.entries > 0.0 {
            all.bytes / all.entries
        } else {
            ENTRY
        };
        Ok(Counted {
            entries: all.entries + between as f64 / each.max(1.0),
            bytes: all.bytes + between as f64,
        })
    }
}

fn sum(all: Vec<Counted>) -> Counted {
    let mut out = Counted::default();
    for c in all {
        out.entries += c.entries;
        out.bytes += c.bytes;
    }
    out
}
