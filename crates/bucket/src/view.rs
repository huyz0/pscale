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
use pscale_sst::entry::cmp_key;
use pscale_sst::manifest::sorted_files;
use pscale_sst::{Error, KeyRange, Keyring, Lookup, Result, Sst, SstMeta};

use crate::manifest::Manifest;
use crate::store::sst_key;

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
    max_ts: u64,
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
    chains: Vec<Chain>,
    keys: Arc<dyn Keyring>,
    /// Never read above this.
    ceiling: u64,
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
        }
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
            (m.min_ts <= at).then_some((c.max_ts, f))
        });
        while let Some((newest, f)) = candidates.next() {
            // A row there may still beat a range tombstone of the same timestamp.
            if best.rank().is_some_and(|r| r >= (newest, true)) {
                break;
            }
            let mut first = pin!(self.lookup(f, key, at));
            match poll_immediate(first.as_mut()).await {
                Some(got) => newer(&mut best, got?),
                None => {
                    // No row waits for the others in the page it lies in.
                    let row = |l: Lookup| ready(Ok(l.detached()));
                    best = best.detached();
                    let rest = candidates.map(|(_, f)| self.lookup(f, key, at).and_then(row));
                    let (one, others) = try_join(first.and_then(row), try_join_all(rest)).await?;
                    newer(&mut best, one);
                    others.into_iter().for_each(|l| newer(&mut best, l));
                    break;
                }
            }
        }
        let (ts, value) = match best {
            Lookup::Absent => return Ok(None),
            Lookup::Found { ts, value } => (ts, Some(value)),
            Lookup::Deleted { ts, .. } => (ts, None),
        };
        // A drop hides every older version of the key with this one.
        if !self.manifest.set.drops.is_empty() && self.manifest.set.dropped(key, ts) {
            return Ok(None);
        }
        Ok(Some(Found {
            ts: Timestamp::from_u64(ts),
            value,
        }))
    }
}

fn newer(best: &mut Lookup, got: Lookup) {
    if got.rank() > best.rank() {
        *best = got;
    }
}
