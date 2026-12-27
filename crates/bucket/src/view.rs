//! The files of a bucket at one version of its manifest, and point reads over them.
//!
//! A read takes its view and its memory in one step of the engine, then reads the view outside
//! it: a view never changes. Every read is at the lower of its snapshot and the view's
//! `folded_through` (decision OQ-58): memory answered for all later commits, and a manifest
//! loaded later may hold some of them.

use std::pin::pin;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::{TryFutureExt, poll_immediate, ready, try_join, try_join_all};
use pscale_blob::BlobError;
use pscale_cache::{Cache, CacheClass, CachedObject};
use pscale_clock::Timestamp;
use pscale_sst::block::TARGET_BLOCK;
use pscale_sst::entry::cmp_key;
use pscale_sst::manifest::sorted_files;
use pscale_sst::{Error, KeyRange, Keyring, Lookup, Result, Sst, SstMeta};

use crate::cursor::{READ_BLOCKS, SCAN_BYTES};
use crate::manifest::Manifest;
use crate::store::sst_key;
use crate::waste::Waste;

mod apart;

/// One file.
pub(crate) struct File {
    /// Its place in the manifest's set.
    entry: usize,
    pub(crate) object: CachedObject,
    /// Where it may hold anything, inside its clip.
    pub(crate) extent: KeyRange,
}

/// Files with disjoint extents, in key order: the run, or one L0 file, which a compaction may have
/// cut into several.
pub(crate) struct Chain {
    pub(crate) files: Vec<File>,
    /// The newest version in any of them.
    pub(crate) max_ts: u64,
    /// They are no part of the run.
    pub(crate) new: bool,
    /// Whether to look for keys that it has not.
    worth: apart::Worth,
}

impl Chain {
    /// The one file that may hold `key`.
    fn file(&self, key: &[u8]) -> Option<&File> {
        let i = self
            .files
            .partition_point(|f| cmp_key(&f.extent.start, key).is_le());
        let f = self.files.get(i.checked_sub(1)?)?;
        f.extent.contains(key).then_some(f)
    }

    /// Its files that may hold some of `range`.
    pub(crate) fn files_in(&self, range: &KeyRange) -> &[File] {
        let reached = |f: &File| !f.extent.end.as_ref().is_some_and(|e| *e <= range.start);
        let first = self.files.partition_point(|f| !reached(f));
        let some = &self.files[first..];
        let past = |f: &File| range.end.as_ref().is_some_and(|e| *e <= f.extent.start);
        let few = some.iter().take_while(|f| !past(f)).count();
        &some[..few]
    }

    /// Its files that may hold a newer version of some of `keys` than `best`, of those keys that
    /// `wanted` tells, with their numbers.
    fn asked(
        &self,
        view: &View,
        keys: &[&[u8]],
        best: &[Lookup],
        at: u64,
        wanted: impl Fn(usize) -> bool,
    ) -> Asked<'_> {
        let mut asked: Asked<'_> = Vec::with_capacity(1);
        for (i, (key, best)) in keys.iter().zip(best).enumerate() {
            // A row here may still beat a range tombstone of the same timestamp.
            if !wanted(i) || best.rank().is_some_and(|r| r >= (self.max_ts, true)) {
                continue;
            }
            // Neighbours lie in one file as a rule.
            if let Some((f, which)) = asked.last_mut()
                && f.extent.contains(key)
            {
                which.push(i as u32);
                continue;
            }
            let Some(f) = self.file(key).filter(|f| view.meta(f).min_ts <= at) else {
                continue;
            };
            match asked.iter_mut().rfind(|(g, _)| std::ptr::eq(*g, f)) {
                Some((_, which)) => which.push(i as u32),
                None => {
                    let mut which = Vec::with_capacity(keys.len() - i);
                    which.push(i as u32);
                    asked.push((f, which));
                }
            }
        }
        asked
    }
}

/// A version found in the files: its commit timestamp and value, none for a delete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The commit timestamp (of the delete, for a deleted key).
    pub ts: Timestamp,
    /// The value. It may lie in a page of the cache, which then lives as long as it does: a
    /// caller that waits for anything copies it first.
    pub value: Option<Bytes>,
}

/// The immutable files of one manifest version.
pub struct View {
    manifest: Arc<Manifest>,
    /// Newest first, by the newest version each holds.
    pub(crate) chains: Vec<Chain>,
    keys: Arc<dyn Keyring>,
    /// Never read above this.
    ceiling: u64,
    waste: Arc<Waste>,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View")
            .field("bucket", &self.manifest.bucket)
            .field("seq", &self.manifest.seq)
            .field("files", &self.manifest.set.ssts.len())
            .finish_non_exhaustive()
    }
}

/// True when a read failed because an object is gone: another leader compacted it away, and the
/// bucket's manifest now names others.
pub fn is_gone(e: &Error) -> bool {
    matches!(e, Error::Read(e) if matches!(e.downcast_ref(), Some(BlobError::NotFound)))
}

impl View {
    /// The files `manifest` names, read through `cache` and opened under `keys`. No request.
    pub fn new(manifest: Arc<Manifest>, cache: &Cache, keys: Arc<dyn Keyring>) -> Self {
        let ssts = &manifest.set.ssts;
        let groups = sorted_files(&ssts.iter().collect::<Vec<_>>(), &KeyRange::all()).into_iter();
        let mut chains: Vec<Chain> = groups
            .map(|group: Vec<usize>| Chain {
                worth: apart::Worth::default(),
                new: group.iter().any(|&i| ssts[i].level == 0),
                max_ts: group
                    .iter()
                    .map(|&i| ssts[i].meta.max_ts)
                    .max()
                    .unwrap_or(0),
                files: group
                    .into_iter()
                    .map(|entry| {
                        let e = &ssts[entry];
                        File {
                            entry,
                            object: cache.object(
                                sst_key(manifest.bucket, e.id),
                                Some(e.meta.object_len),
                                CacheClass::Data,
                            ),
                            extent: e.extent(),
                        }
                    })
                    .collect(),
            })
            .collect();
        chains.sort_by_key(|c| std::cmp::Reverse(c.max_ts));
        View {
            ceiling: u64::MAX,
            manifest,
            chains,
            keys,
            waste: Arc::default(),
        }
    }

    /// What reads of it waste is counted there.
    pub fn counted_in(mut self, waste: Arc<Waste>) -> Self {
        self.waste = waste;
        self
    }

    pub(crate) fn waste(&self) -> &Waste {
        &self.waste
    }

    /// The manifest it shows.
    pub fn manifest(&self) -> &Arc<Manifest> {
        &self.manifest
    }

    /// The timestamp a read at snapshot `ts` reads the files at.
    pub fn read_ts(&self, ts: Timestamp) -> u64 {
        let top = self.manifest.folded_through.min(self.ceiling);
        ts.as_u64().min(top)
    }

    /// These files in the place of `gone`, whose objects another leader deleted: read no higher
    /// than those were, since memory was taken with them, or a read would see part of a later
    /// leader's commit.
    pub fn instead_of(mut self, gone: &View) -> Self {
        self.ceiling = gone.read_ts(Timestamp::MAX);
        self
    }

    pub(crate) fn chains(&self) -> &[Chain] {
        &self.chains
    }

    pub(crate) fn meta(&self, f: &File) -> &SstMeta {
        &self.manifest.set.ssts[f.entry].meta
    }

    pub(crate) fn sst(&self, f: &File) -> Sst<'_> {
        Sst::new(self.meta(f), &*self.keys)
    }

    async fn lookup(&self, f: &File, key: &[u8], at: u64) -> Result<Lookup> {
        self.sst(f).get(&f.object, key, at).await
    }

    /// The newest version of `key` in the files committed at or before `ts`; a delete too, and
    /// none if the files never held the key at `ts` or a dropped range covers it.
    ///
    /// Files are asked newest first, and the search ends at the first version no later file can
    /// beat. Once one answer has to wait for a fetch the rest are asked at once, so a cold read
    /// takes the rounds of one file however many there are.
    pub async fn get(&self, key: &[u8], ts: Timestamp) -> Result<Option<Found>> {
        let at = self.read_ts(ts);
        let mut best = Lookup::Absent;
        let mut candidates = self.chains.iter().filter_map(|c| {
            let f = c.file(key)?;
            let m = self.meta(f);
            (m.min_ts <= at).then_some((c.max_ts, f, c.new))
        });
        let (mut new, mut all) = (0u64, 0u64);
        while let Some((newest, f, is_new)) = candidates.next() {
            // A row there may still beat a range tombstone of the same timestamp.
            if best.rank().is_some_and(|r| r >= (newest, true)) {
                break;
            }
            (new, all) = (new + u64::from(is_new), all + 1);
            let mut first = pin!(self.lookup(f, key, at));
            match poll_immediate(first.as_mut()).await {
                Some(got) => newer(&mut best, got?),
                None => {
                    // No row waits for the others in the page it lies in.
                    let row = |l: Lookup| ready(Ok(l.detached()));
                    best = best.detached();
                    let rest = candidates.map(|(_, f, is_new)| {
                        (new, all) = (new + u64::from(is_new), all + 1);
                        self.lookup(f, key, at).and_then(row)
                    });
                    let (one, others) = try_join(first.and_then(row), try_join_all(rest)).await?;
                    newer(&mut best, one);
                    others.into_iter().for_each(|l| newer(&mut best, l));
                    break;
                }
            }
        }
        self.waste
            .looked_once(new.saturating_sub(1), all.saturating_sub(1));
        Ok(self.found(key, best))
    }

    /// The answer for `key`, whose newest version in the files is `best`.
    fn found(&self, key: &[u8], best: Lookup) -> Option<Found> {
        let (ts, value) = match best {
            Lookup::Absent => return None,
            Lookup::Found { ts, value } => (ts, Some(value)),
            Lookup::Deleted { ts, .. } => (ts, None),
        };
        // A drop hides every older version of the key with this one.
        if !self.manifest.set.drops.is_empty() && self.manifest.set.dropped(key, ts) {
            return None;
        }
        Some(Found {
            ts: Timestamp::from_u64(ts),
            value,
        })
    }

    /// [`View::get`] for the first of `keys`, all of one database, in their order: for one at least,
    /// and for all unless their blocks are long. Files are asked once for all the keys they may
    /// hold, so blocks that are not at hand are read together: it takes the rounds of one read, and
    /// no more requests than reads one by one.
    ///
    /// If all keys are `known` to have a row, one that only one chain may have is there, and no filter
    /// needs a look: the others say they have not, or have nothing where it and its neighbours lie.
    pub async fn get_many(
        &self,
        keys: &[&[u8]],
        ts: Timestamp,
        known: bool,
    ) -> Result<Vec<Option<Found>>> {
        let at = self.read_ts(ts);
        let apart = self.apart(keys, known)?;
        let mut best: Vec<_> = keys.iter().map(|_| Lookup::Absent).collect();
        // How many keys are answered, and from which chain on each needs a read, if any.
        let mut end = keys.len();
        let mut cold = vec![usize::MAX; keys.len()];
        let mut room = LOOKUP_BYTES;
        // How many keys each chain is asked for.
        let mut looks = vec![0; self.chains.len()];
        for (n, c) in self.chains.iter().enumerate() {
            let wanted = |i| cold[i] == usize::MAX && apart.may_have(n, i);
            let asked = c.asked(self, &keys[..end], &best, at, wanted);
            looks[n] = asked.iter().map(|(_, which)| which.len()).sum();
            for (f, which) in asked {
                let some: Vec<&[u8]> = which.iter().map(|i| keys[*i as usize]).collect();
                let sure = apart.sure(n, &which);
                let got = self
                    .sst(f)
                    .at_hand(&f.object, &some, at, &mut room, &sure)?;
                end = answered(end, &which, got.len());
                for (i, l) in which.into_iter().zip(got) {
                    match l {
                        Some(l) => newer(&mut best[i as usize], l),
                        None => cold[i as usize] = n,
                    }
                }
            }
        }
        if cold[..end].iter().any(|c| *c != usize::MAX) {
            // No row waits for the others in the page it lies in.
            best = best.into_iter().map(Lookup::detached).collect();
            let asked = (self.chains.iter().enumerate()).flat_map(|(n, c)| {
                let wanted = |i| cold[i] <= n && apart.may_have(n, i);
                let asked = c.asked(self, &keys[..end], &best, at, wanted);
                asked.into_iter().map(move |a| (a, n))
            });
            let asked: Vec<_> = asked.collect();
            // Where they are cold they were counted above.
            for ((_, which), n) in &asked {
                looks[*n] += which.iter().filter(|i| cold[**i as usize] < *n).count();
            }
            let share = (SCAN_BYTES / asked.len().max(1)).min(LOOKUP_BYTES);
            let (cold, apart) = (&cold, &apart);
            let reads = asked.into_iter().map(|((f, which), n)| async move {
                // Not for a key that a newer file, asked at the same time, may still have.
                let mut sure = apart.sure(n, &which);
                for (sure, i) in sure.iter_mut().zip(&which) {
                    *sure &= cold[*i as usize] == n;
                }
                let some: Vec<&[u8]> = which.iter().map(|i| keys[*i as usize]).collect();
                let (sst, mut room) = (self.sst(f), share);
                let got = sst.get_many(&f.object, &some, at, &mut room, &sure).await?;
                let got: Vec<_> = got.into_iter().map(Lookup::detached).collect();
                Ok((which, got))
            });
            for (which, got) in try_join_all(reads).await? {
                end = answered(end, &which, got.len());
                for (i, l) in which.into_iter().zip(got) {
                    newer(&mut best[i as usize], l);
                }
            }
        }
        let mut all = Looks::default();
        let looked = self.chains.iter().zip(looks);
        looked.for_each(|(c, n)| all.at(c, n));
        all.tell(&self.waste);
        let found = keys.iter().zip(best).take(end);
        Ok(found.map(|(k, l)| self.found(k, l)).collect())
    }
}

/// The most bytes of blocks that a lookup of many keys holds of those in memory, or reads of one
/// file: 64 blocks of short rows and some more. All it reads at once are [`SCAN_BYTES`], or a block a
/// file.
pub(crate) const LOOKUP_BYTES: usize = 80 * TARGET_BLOCK;

/// How often chains were asked for some keys: those that need no other are the most that one was asked for.
#[derive(Default)]
pub(crate) struct Looks {
    new: (u64, u64),
    all: (u64, u64),
}

impl Looks {
    /// `chain` was asked for `n` of them.
    pub(crate) fn at(&mut self, chain: &Chain, n: usize) {
        let n = n as u64;
        let add = |(sum, most): &mut (u64, u64)| (*sum, *most) = (*sum + n, n.max(*most));
        add(&mut self.all);
        if chain.new {
            add(&mut self.new);
        }
    }

    pub(crate) fn tell(self, waste: &Waste) {
        waste.looked(self.new.0 - self.new.1, self.all.0 - self.all.1);
    }
}

/// Files, and the numbers of the keys that each is asked for.
type Asked<'a> = Vec<(&'a File, Vec<u32>)>;

/// How many of the first `end` keys have answers if a file asked for `which` answered `got`.
fn answered(end: usize, which: &[u32], got: usize) -> usize {
    which.get(got).map_or(end, |i| end.min(*i as usize))
}

/// From this many files in a row on, a scan is cut between them, which takes no read.
const MANY_FILES: usize = 16;
/// The most index partitions read to cut a scan, or one a file if those are more: a query may
/// stop early.
const FINE: usize = 8;
/// The GETs with which a scan made whole comes to its largest reads in one chain, about. A
/// part begins with a largest one, so a scan in parts has as many to spend.
const RAMP: usize = 4;

/// Where to cut a scan ([`View::fences`]).
#[derive(Debug, Default)]
pub struct Fences {
    /// The keys, in no order.
    pub keys: Vec<Vec<u8>>,
    /// The most parts to make, if there is a bound.
    pub most: Option<usize>,
}

impl View {
    /// Keys to cut a scan of `range` at: between two neighbours lie [`READ_BLOCKS`] blocks of the
    /// largest chain, what a scan's largest read holds, or more, so a scan made in parts makes about
    /// the reads of one made whole. Each other chain costs each part a read of its own: the
    /// more chains, the fewer parts, so that those stay a quarter of all.
    pub async fn fences(&self, range: &KeyRange) -> Result<Fences> {
        let meets = |f: &&File| !range.intersect(&f.extent).is_empty();
        let met = self.chains.iter().map(|c| async move {
            let files: Vec<&File> = c.files.iter().filter(meets).collect();
            Ok((self.weigh(&files, range).await?, files))
        });
        let mut met = try_join_all(met).await?;
        met.retain(|(bytes, _)| *bytes > 0);
        let others = met.len().saturating_sub(1);
        let Some((bytes, files)) = met.into_iter().max_by_key(|(bytes, _)| *bytes) else {
            return Ok(Fences::default());
        };
        let reads = bytes / (READ_BLOCKS * TARGET_BLOCK) as u64;
        let most = (reads as usize / 4 + RAMP * (others + 1)).checked_div(others);
        let part = |f: &File| range.intersect(&f.extent);
        if files.len() >= MANY_FILES {
            let keys = files.into_iter().skip(1).map(|f| part(f).start).collect();
            return Ok(Fences { keys, most });
        }
        let fine = FINE.div_ceil(files.len().max(1));
        let asked = files.into_iter().map(|f| async move {
            let sst = self.sst(f);
            sst.fences(&f.object, &part(f), READ_BLOCKS, fine).await
        });
        let keys = try_join_all(asked).await?.concat();
        Ok(Fences { keys, most })
    }

    /// Bytes of data that `files`, those of one chain that `range` meets, hold of it, about. The
    /// first and the last of a few are asked, as they may hold more than that; the scan needs
    /// what is read for it.
    async fn weigh(&self, files: &[&File], range: &KeyRange) -> Result<u64> {
        let edge = |i: usize| i == 0 || i + 1 == files.len();
        let each = files.iter().enumerate().map(|(i, f)| async move {
            let sst = self.sst(f);
            if files.len() >= MANY_FILES || !edge(i) {
                return Ok(sst.holds(range));
            }
            sst.weigh(&f.object, &range.intersect(&f.extent)).await
        });
        Ok(try_join_all(each).await?.into_iter().sum())
    }
}

fn newer(best: &mut Lookup, got: Lookup) {
    if got.rank() > best.rank() {
        *best = got;
    }
}
