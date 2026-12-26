//! Many short key ranges at once over memory and files, as [`MergeScan`](crate::MergeScan) reads
//! one long one.

use futures_util::future::try_join_all;
use pscale_clock::Timestamp;
use pscale_sst::entry::cmp_key;
use pscale_sst::{Error, Few, KeyRange, Result};

use crate::cursor::SCAN_BYTES;
use crate::merge::Chunk;
use crate::view::{File, LOOKUP_BYTES, Looks, View};

/// The bytes of entries taken from one file for all ranges together, about.
const FEW_BYTES: usize = 64 << 10;

/// What a view's files hold of some ranges.
#[derive(Debug, Default)]
pub struct FewRows {
    /// Of each chain, its files in the order of their keys.
    chains: Vec<Vec<Few>>,
    whole: usize,
}

/// A place in one chain's entries.
#[derive(Clone, Copy, Default)]
struct Place {
    file: usize,
    entry: usize,
}

impl FewRows {
    /// Of the first `ranges` ranges, which have no files.
    pub fn none(ranges: usize) -> Self {
        Self {
            chains: Vec::new(),
            whole: ranges,
        }
    }

    /// How many of the ranges, from the first on, [`FewRows::merge`] can tell all rows of.
    pub fn whole(&self) -> usize {
        self.whole
    }

    /// Gives `row` the live rows of the ranges that begin before `until`, all that there are if it is
    /// none, in the order of their keys: those of the files `view`, and over them what `memory` holds
    /// of the same ranges as of the same moment.
    pub fn merge(
        &self,
        view: Option<&View>,
        memory: &Chunk,
        until: Option<&[u8]>,
        mut row: impl FnMut(&[u8], &[u8]),
    ) {
        let set = view.map(|v| &v.manifest().set);
        let drops = set.filter(|s| !s.drops.is_empty());
        let mut at = vec![Place::default(); self.chains.len()];
        let mut held = 0;
        loop {
            let mut next: Option<pscale_sst::FewEntry<'_>> = None;
            for (chain, at) in self.chains.iter().zip(&mut at) {
                let Some(e) = entry(chain, at) else {
                    continue;
                };
                let order = next.map(|n| cmp_key(e.key, n.key).then(n.ts.cmp(&e.ts)));
                if order.is_none_or(std::cmp::Ordering::is_lt) {
                    next = Some(e);
                }
            }
            // Memory's version is the newer.
            let kept = memory.seen(held);
            let (key, value) = match (next, kept) {
                (None, None) => return,
                (Some(e), kept) if kept.is_none_or(|(k, _)| cmp_key(e.key, k).is_lt()) => {
                    let dropped = drops.is_some_and(|s| s.dropped(e.key, e.ts));
                    (e.key, e.value.filter(|_| !dropped))
                }
                (_, Some(kept)) => {
                    held += 1;
                    kept
                }
                (Some(_), None) => unreachable!("taken above"),
            };
            if until.is_some_and(|u| cmp_key(key, u).is_ge()) {
                return;
            }
            for (chain, at) in self.chains.iter().zip(&mut at) {
                if entry(chain, at).is_some_and(|e| e.key == key) {
                    at.entry += 1;
                }
            }
            if let Some(value) = value {
                row(key, value);
            }
        }
    }
}

/// The entry of `chain` at `at`, which moves on to the file that has it.
#[inline]
fn entry<'a>(chain: &'a [Few], at: &mut Place) -> Option<pscale_sst::FewEntry<'a>> {
    loop {
        if let Some(e) = chain.get(at.file)?.get(at.entry) {
            return Some(e);
        }
        *at = Place {
            file: at.file + 1,
            entry: 0,
        };
    }
}

impl View {
    /// The rows of the first of `ranges`, those of one database, in order and apart from each other,
    /// that the files hold at `ts`: none, perhaps, as a range with very many is one for a
    /// [`Cursor`](crate::Cursor). Every file is asked at once, and once for all ranges, so it takes the
    /// rounds of one lookup.
    pub async fn few(&self, ranges: &[KeyRange], ts: Timestamp) -> Result<FewRows> {
        let apart = |w: &[KeyRange]| w[0].end.as_ref().is_some_and(|e| *e <= w[1].start);
        if !ranges.windows(2).all(apart) {
            return Err(Error::Internal("ranges out of order"));
        }
        let at = self.read_ts(ts);
        let mut asked: Vec<(usize, &File, Vec<u32>)> = Vec::new();
        for (n, c) in self.chains.iter().enumerate() {
            for (i, r) in ranges.iter().enumerate() {
                for f in c.files_in(r).iter().filter(|f| self.meta(f).min_ts <= at) {
                    match asked.last_mut() {
                        Some((m, g, which)) if *m == n && std::ptr::eq(*g, f) => {
                            which.push(i as u32);
                        }
                        _ => asked.push((n, f, vec![i as u32])),
                    }
                }
            }
        }
        let mut looks = Looks::default();
        for one in asked.chunk_by(|a, b| a.0 == b.0) {
            let n = one.iter().map(|(_, _, which)| which.len()).sum();
            looks.at(&self.chains[one[0].0], n);
        }
        looks.tell(self.waste());
        let blocks = (SCAN_BYTES / asked.len().max(1)).min(LOOKUP_BYTES);
        let reads = asked.iter().map(|(_, f, which)| async move {
            let some;
            let ranges = if which.len() == ranges.len() {
                ranges
            } else {
                some = Vec::from_iter(which.iter().map(|i| ranges[*i as usize].clone()));
                &some
            };
            let mut sst = self.sst(f);
            // A range may go on past what the file still counts for.
            sst.clip = f.extent.clone();
            sst.few(&f.object, ranges, at, (FEW_BYTES, blocks)).await
        });
        let read = try_join_all(reads).await?;
        let mut rows = FewRows::none(ranges.len());
        rows.chains.resize_with(self.chains.len(), Vec::new);
        for ((n, _, which), few) in asked.iter().zip(read) {
            if let Some(i) = which.get(few.whole()) {
                rows.whole = rows.whole.min(*i as usize);
            }
            rows.chains[*n].push(few);
        }
        rows.chains.retain(|c| !c.is_empty());
        Ok(rows)
    }
}
