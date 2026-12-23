//! A bucket's manifest (decision OQ-58): which files hold it, how far they reach, who may write
//! it, and which objects are to be deleted. One MACed record, replaced whole by compare-and-swap.
//!
//! `"PSCM" | format u8 | bucket u64 | writer u64 | nonce u64 | epoch u64 | term u64 | seq u64 |
//! owner_group u64 | folded_through u64 | freeze_index u64 | gc_horizon u64 | next_l0 u64 |
//! retired count u32 | (id u128, at u64)* | folds count u32 | (freeze u64, id u128, digest [32])* |
//! search | SST set | tag [32]`, integers big-endian, the tag
//! HMAC-SHA-256 under the cell integrity key over everything before it. The bucket inside means
//! a manifest copied to another bucket's key fails its check. Format 2 has `search`, what [`Search`]
//! says; a bucket that never had a search index stays in format 1, which has none.

use std::sync::Arc;

use bytes::Bytes;
use pscale_blob::Version;
use pscale_crypto::MacKey;
use pscale_sst::Keyring;
use pscale_sst::manifest::{MAX_SET_BYTES, SstSet};

use crate::store::{ManifestStore, StoreError, Swap};

mod search;

pub use search::{MAX_PACKS, MAX_SET, Search};

const MAGIC: &[u8; 4] = b"PSCM";
/// The format of a manifest without search indexes, and of one with them.
const FORMATS: [u8; 2] = [1, 2];
const TAG: usize = 32;
/// The most objects a manifest lists for deletion: a compaction waits for deletes past half.
pub const MAX_RETIRED: usize = 40_000;
/// The most folds it carries for the next install record: a fold waits past them.
pub const MAX_FOLDS: usize = 100;
/// The largest manifest: a full SST set, full lists, and the rest. No reader takes in more.
pub const MAX_BYTES: usize =
    MAX_SET_BYTES + 24 * MAX_RETIRED + 56 * MAX_FOLDS + (4 << 10) + search::MAX_BYTES;
/// Conditional writes tried before an outcome is given up as unknown.
const ATTEMPTS: usize = 4;

/// Who may write a manifest: the bucket's epoch, then the Raft term its writer leads its group
/// in, compared in that order. A new owner's group counts its own terms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fence {
    /// The bucket's epoch (OQ-2).
    pub epoch: u64,
    /// The writer's Raft term.
    pub term: u64,
}

/// An object no manifest names any more, to be deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retired {
    /// The SST's id.
    pub id: u128,
    /// When it was retired, a timestamp of the writer's clock.
    pub at: u64,
}

/// A fold the manifest took: what an install record names it by (OQ-21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fold {
    /// The log index of the freeze whose part it holds.
    pub freeze_index: u64,
    /// The SST's id.
    pub id: u128,
    /// The digest of its content: equal on every node that builds it from the log.
    pub digest: [u8; 32],
}

/// A bucket's manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// The bucket.
    pub bucket: u64,
    /// The epoch and term it was written under.
    pub fence: Fence,
    /// One more than the manifest it replaced.
    pub seq: u64,
    /// The group that owns the bucket.
    pub owner_group: u64,
    /// The newest commit timestamp in the files. A commit at or below it that is not in them is of
    /// a transaction over several groups, and newer than every version of its keys that is.
    pub folded_through: u64,
    /// The log index of the newest freeze folded.
    pub freeze_index: u64,
    /// The highest horizon a compaction dropped versions at: no read below it is right.
    pub gc_horizon: u64,
    /// The seq the next L0 file takes.
    pub next_l0: u64,
    /// Objects to delete.
    pub retired: Vec<Retired>,
    /// The folds no install record its writer applied covers yet, oldest first.
    pub folds: Vec<Fold>,
    /// The search indexes over the rows, if there ever were any.
    pub search: Option<Search>,
    /// The files.
    pub set: SstSet,
}

/// Why a manifest could not be read or written.
#[derive(Debug)]
pub enum ManifestError {
    /// The store failed, and nothing was written.
    Store(StoreError),
    /// Not a manifest this cell wrote for this bucket.
    Integrity,
    /// Older than one this node saw: a restored or replayed object.
    Regressed,
    /// It names a fold that the group's log does not: another group with this one's keys, such as
    /// a copy of its disk, writes it too.
    Foreign,
    /// Written under a higher epoch or term than this node's.
    Fenced(Fence),
    /// An edit names an object that is, or was, on its way to deletion.
    Retired(u128),
    /// Past [`MAX_BYTES`] or another of the limits here: nothing was written.
    TooLarge,
    /// The set of files does not encode or open.
    Set(pscale_sst::Error),
    /// Whether the write took effect is unknown, and stays so for now.
    Ambiguous,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => write!(f, "manifest store: {e}"),
            Self::Integrity => write!(f, "not this bucket's manifest"),
            Self::Regressed => write!(f, "a manifest older than one already seen"),
            Self::Foreign => write!(f, "a manifest with a fold that is not in the log"),
            Self::Fenced(by) => write!(f, "fenced by epoch {} term {}", by.epoch, by.term),
            Self::Retired(id) => write!(f, "object {id:032x} is retired"),
            Self::TooLarge => write!(f, "the manifest is too large"),
            Self::Set(e) => write!(f, "manifest SST set: {e}"),
            Self::Ambiguous => write!(f, "the manifest write's outcome is unknown"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl From<StoreError> for ManifestError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

/// The writer's mark: tells its bytes from a rival's equal manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    writer: u64,
    nonce: u64,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take::<4>().map(u32::from_be_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take::<8>().map(u64::from_be_bytes)
    }
}

impl Manifest {
    fn encode(&self, mac: &MacKey, stamp: Stamp) -> Result<Bytes, ManifestError> {
        let set = self.set.encode().map_err(ManifestError::Set)?;
        let mut out = Vec::with_capacity(
            128 + 24 * self.retired.len() + 56 * self.folds.len() + set.len() + TAG,
        );
        out.extend_from_slice(MAGIC);
        out.push(FORMATS[usize::from(self.search.is_some())]);
        for v in [
            self.bucket,
            stamp.writer,
            stamp.nonce,
            self.fence.epoch,
            self.fence.term,
            self.seq,
            self.owner_group,
            self.folded_through,
            self.freeze_index,
            self.gc_horizon,
            self.next_l0,
        ] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(&(self.retired.len() as u32).to_be_bytes());
        for r in &self.retired {
            out.extend_from_slice(&r.id.to_be_bytes());
            out.extend_from_slice(&r.at.to_be_bytes());
        }
        out.extend_from_slice(&(self.folds.len() as u32).to_be_bytes());
        for f in &self.folds {
            out.extend_from_slice(&f.freeze_index.to_be_bytes());
            out.extend_from_slice(&f.id.to_be_bytes());
            out.extend_from_slice(&f.digest);
        }
        if let Some(s) = &self.search {
            s.encode(&mut out);
        }
        out.extend_from_slice(&set);
        let full = self.search.as_ref().is_some_and(Search::is_too_large)
            || self.retired.len() > MAX_RETIRED
            || self.folds.len() > MAX_FOLDS;
        if full || out.len() + TAG > MAX_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let tag = mac.sign(&out);
        out.extend_from_slice(&tag);
        Ok(Bytes::from(out))
    }

    fn decode(
        mac: &MacKey,
        bucket: u64,
        bytes: &[u8],
        keys: &dyn Keyring,
    ) -> Result<(Self, Stamp), ManifestError> {
        let bad = ManifestError::Integrity;
        let Some(len) = bytes
            .len()
            .checked_sub(TAG)
            .filter(|_| bytes.len() <= MAX_BYTES)
        else {
            return Err(bad);
        };
        let (body, tag) = bytes.split_at(len);
        mac.verify(body, tag)
            .map_err(|_| ManifestError::Integrity)?;
        let mut r = Reader(body);
        let head = |r: &mut Reader<'_>| -> Option<(Manifest, Stamp)> {
            if &r.take::<4>()? != MAGIC {
                return None;
            }
            let [format] = r.take::<1>()?;
            if !FORMATS.contains(&format) || r.u64()? != bucket {
                return None;
            }
            let stamp = Stamp {
                writer: r.u64()?,
                nonce: r.u64()?,
            };
            let mut m = Manifest {
                bucket,
                fence: Fence {
                    epoch: r.u64()?,
                    term: r.u64()?,
                },
                seq: r.u64()?,
                owner_group: r.u64()?,
                folded_through: r.u64()?,
                freeze_index: r.u64()?,
                gc_horizon: r.u64()?,
                next_l0: r.u64()?,
                ..Manifest::default()
            };
            for _ in 0..r.u32()? {
                m.retired.push(Retired {
                    id: u128::from_be_bytes(r.take::<16>()?),
                    at: r.u64()?,
                });
            }
            for _ in 0..r.u32()? {
                m.folds.push(Fold {
                    freeze_index: r.u64()?,
                    id: u128::from_be_bytes(r.take::<16>()?),
                    digest: r.take::<32>()?,
                });
            }
            if format == FORMATS[1] {
                m.search = Some(Search::decode(r)?);
            }
            Some((m, stamp))
        };
        let (mut m, stamp) = head(&mut r).ok_or(bad)?;
        m.set = SstSet::decode(r.0, keys).map_err(ManifestError::Set)?;
        Ok((m, stamp))
    }

    /// Names `id` as an object to delete, once.
    pub fn retire(&mut self, id: u128, at: u64) {
        if !self.retired.iter().any(|r| r.id == id) {
            self.retired.push(Retired { id, at });
        }
    }
}

/// A manifest as the store holds it, with the version a write must replace.
#[derive(Clone, Debug)]
pub struct Loaded {
    /// The manifest.
    pub manifest: Arc<Manifest>,
    version: Version,
}

/// What became of a write.
#[derive(Debug)]
pub enum Written {
    /// It is the manifest now, or was until another replaced it.
    Committed(Loaded),
    /// It never took effect: this one was there first.
    Lost(Loaded),
    /// Other writes followed the one it was to replace, and nothing tells if ours was among
    /// them. The state to go on from is this one.
    Overtaken(Loaded),
}

/// One node's access to one bucket's manifest: checks, fences and settles what it reads and
/// writes.
pub struct Manifests {
    store: Arc<dyn ManifestStore>,
    keys: Arc<dyn Keyring>,
    mac: Arc<MacKey>,
    bucket: u64,
    writer: u64,
    nonce: u64,
    /// The highest (epoch, seq) seen: nothing lower is believed again.
    seen: (u64, u64),
}

impl std::fmt::Debug for Manifests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Manifests")
            .field("bucket", &self.bucket)
            .field("writer", &self.writer)
            .field("seen", &self.seen)
            .finish_non_exhaustive()
    }
}

impl Manifests {
    /// `bucket`'s manifest as node `writer` sees it. `nonce` starts the writer's sequence of
    /// marks and must differ across its restarts (the runtime draws it at random).
    pub fn new(
        store: Arc<dyn ManifestStore>,
        keys: Arc<dyn Keyring>,
        mac: Arc<MacKey>,
        bucket: u64,
        writer: u64,
        nonce: u64,
    ) -> Self {
        Self {
            store,
            keys,
            mac,
            bucket,
            writer,
            nonce,
            seen: (0, 0),
        }
    }

    /// The bucket.
    pub fn bucket(&self) -> u64 {
        self.bucket
    }

    async fn read(&mut self) -> Result<Option<(Loaded, Stamp)>, ManifestError> {
        let Some((bytes, version)) = self.store.load(self.bucket).await? else {
            // A manifest is never deleted: none after one was seen is an old state.
            return match self.seen {
                (0, 0) => Ok(None),
                _ => Err(ManifestError::Regressed),
            };
        };
        let (m, stamp) = Manifest::decode(&self.mac, self.bucket, &bytes, &*self.keys)?;
        let at = (m.fence.epoch, m.seq);
        if at < self.seen {
            return Err(ManifestError::Regressed);
        }
        self.seen = at;
        let loaded = Loaded {
            manifest: Arc::new(m),
            version,
        };
        Ok(Some((loaded, stamp)))
    }

    /// The manifest now, for a node under `me`; none if the bucket has none yet. One request.
    pub async fn load(&mut self, me: Fence) -> Result<Option<Loaded>, ManifestError> {
        let got = self.read().await?.map(|(l, _)| l);
        match got {
            Some(l) if l.manifest.fence > me => Err(ManifestError::Fenced(l.manifest.fence)),
            l => Ok(l),
        }
    }

    /// Writes `next` over `base` (none: the bucket's first manifest) under `me`, which with the
    /// bucket and the next seq is stamped on it. An unknown outcome is settled by reading back:
    /// one more request, and the same write again while the old version is still there.
    pub async fn write(
        &mut self,
        base: Option<&Loaded>,
        mut next: Manifest,
        me: Fence,
    ) -> Result<Written, ManifestError> {
        let old = base.map(|b| &*b.manifest);
        if let Some(m) = old
            && m.fence > me
        {
            return Err(ManifestError::Fenced(m.fence));
        }
        // A manifest is never deleted, so a first one after another is a mistake.
        if old.is_none() && self.seen != (0, 0) {
            return Err(ManifestError::Regressed);
        }
        next.bucket = self.bucket;
        next.fence = me;
        next.seq = old.map_or(0, |m| m.seq) + 1;
        let was = old.map_or(&[][..], |m| &m.retired);
        for e in &next.set.ssts {
            if was.iter().chain(&next.retired).any(|r| r.id == e.id) {
                return Err(ManifestError::Retired(e.id));
            }
        }
        let was = old.and_then(|m| m.search.as_ref());
        if let Some(id) = next.search.as_ref().and_then(|s| s.retired_pack(was)) {
            return Err(ManifestError::Retired(id));
        }
        self.nonce = self.nonce.wrapping_add(1);
        let stamp = Stamp {
            writer: self.writer,
            nonce: self.nonce,
        };
        let bytes = next.encode(&self.mac, stamp)?;
        let expect = base.map(|b| b.version.clone());
        let mut maybe = false;
        for _ in 0..ATTEMPTS {
            let swap = self
                .store
                .swap(self.bucket, expect.clone(), bytes.clone())
                .await;
            match swap {
                Ok(Swap::Done(version)) => {
                    self.seen = self.seen.max((me.epoch, next.seq));
                    return Ok(Written::Committed(Loaded {
                        manifest: Arc::new(next),
                        version,
                    }));
                }
                Ok(Swap::Refused) => {}
                Ok(Swap::Unknown) => maybe = true,
                Err(e) if maybe => {
                    let _ = e;
                    return Err(ManifestError::Ambiguous);
                }
                Err(e) => return Err(e.into()),
            }
            let there = match self.read().await {
                Ok(there) => there,
                // Whatever stops the read-back, the write may have landed.
                Err(_) if maybe => return Err(ManifestError::Ambiguous),
                Err(e) => return Err(e),
            };
            let Some((there, mark)) = there else {
                // The first manifest did not land yet: again.
                continue;
            };
            if mark == stamp {
                return Ok(Written::Committed(there));
            }
            if Some(&there.version) == expect.as_ref() {
                continue;
            }
            let fence = there.manifest.fence;
            let lost = !maybe || there.manifest.seq <= next.seq;
            return match (lost, fence > me) {
                (_, true) => Err(ManifestError::Fenced(fence)),
                (true, false) => Ok(Written::Lost(there)),
                (false, false) => Ok(Written::Overtaken(there)),
            };
        }
        Err(ManifestError::Ambiguous)
    }
}
