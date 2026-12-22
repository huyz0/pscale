//! [`Cache`]: RAM, then NVMe, then one GET through [`Blob`], with concurrent misses of one block
//! sharing that GET. [`CachedObject`] is the handle a reader holds for one immutable object.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use bytes::Bytes;
use futures_util::future::{BoxFuture, Shared, WeakShared};
use futures_util::{FutureExt, StreamExt};
use pscale_blob::{Blob, BlobError, ByteRange, ObjectKey, Priority};

use crate::key::object_hash;
use crate::nvme::{Found, Nvme, NvmeSettings, NvmeStats};
use crate::pages::{CacheError, PageSettings, Pages};
use crate::ram::Ram;
use crate::{BlockDevice, BlockKey, CacheClass};

/// Sizes of the tiers: node-local settings, from the node's RAM and NVMe.
#[derive(Clone, Debug, PartialEq)]
pub struct CacheSettings {
    /// RAM for data blocks.
    pub ram_data_bytes: usize,
    /// RAM for metadata (manifests, index and filter partitions), never evicted by data.
    pub ram_meta_bytes: usize,
    /// Lock shards of the RAM tier.
    pub ram_shards: usize,
    /// The NVMe tier's layout.
    pub nvme: NvmeSettings,
    /// Warming stops after fetching this share of the NVMe tier.
    pub warm_share: f64,
    /// The managed pages decoded entries live in.
    pub pages: PageSettings,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            ram_data_bytes: 4 << 30,
            ram_meta_bytes: 1 << 30,
            ram_shards: 64,
            nvme: NvmeSettings::default(),
            warm_share: 0.5,
            pages: PageSettings::default(),
        }
    }
}

/// Counters of the cache as a whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Reads answered from RAM.
    pub ram_hits: u64,
    /// Reads answered from NVMe.
    pub nvme_hits: u64,
    /// Reads that needed a GET (their own or one they joined).
    pub misses: u64,
    /// Misses that joined a GET already in flight.
    pub joined: u64,
    /// Blocks a caller's verifier or decoder refused, fetched or read from NVMe.
    pub refused: u64,
    /// Decoded reads that lost a race with a revocation of their database.
    pub revoked: u64,
    /// Bytes of managed pages in use (decoded entries, and pages readers still hold).
    pub page_bytes: u64,
    /// Of those, bytes in mappings of their own (blocks the arena could not fit), and how many
    /// blocks.
    pub overflow_bytes: u64,
    /// Blocks in mappings of their own.
    pub overflow_blocks: u64,
    /// Decoders' workspaces kept for the next miss (in `page_bytes`), at most `KEPT_MAX`.
    pub kept_workspaces: u64,
    /// The NVMe tier's own counters.
    pub nvme: NvmeStats,
    /// Whether the NVMe tier still admits entries (false without one, or after a write error).
    pub nvme_admitting: bool,
}

#[derive(Default)]
struct Counters {
    ram_hits: AtomicU64,
    nvme_hits: AtomicU64,
    misses: AtomicU64,
    joined: AtomicU64,
    refused: AtomicU64,
    revoked: AtomicU64,
}

type Fetch = Shared<BoxFuture<'static, Result<Bytes, BlobError>>>;

/// A GET in flight, as the singleflight map holds it: weakly, so a fetch every reader dropped
/// (a statement timeout, a disconnect) is dropped too, and its guard removes the entry.
struct Pending {
    id: u64,
    priority: Priority,
    fetch: WeakShared<BoxFuture<'static, Result<Bytes, BlobError>>>,
}

/// Removes its fetch's map entry when the fetch ends or is dropped, unless a newer fetch of the
/// same key has replaced it.
struct Leave {
    cache: Cache,
    key: BlockKey,
    to: Admit,
    id: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        let mut inflight = lock(&self.cache.0.inflight);
        let entry = (self.key.clone(), self.to);
        if inflight.get(&entry).is_some_and(|p| p.id == self.id) {
            inflight.remove(&entry);
        }
    }
}

/// Where a fetched range goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Admit {
    /// RAM and NVMe, raw: the plain read path.
    Raw,
    /// NVMe only: RAM will hold the decoded form instead.
    NvmeOnly,
    /// Nowhere: a coalesced span whose blocks are admitted one by one.
    Nothing,
}

/// Checks a fetched block before it is admitted, as the SST reader checks a block's CRC32C.
pub type Verifier = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;

struct Inner {
    blob: Blob,
    ram: Ram,
    pages: Pages,
    nvme: Option<Mutex<Nvme>>,
    /// Keyed by where the fetch admits, too: a reader joins only a fetch that leaves the
    /// tiers as its own would.
    inflight: Mutex<BTreeMap<(BlockKey, Admit), Pending>>,
    next_fetch: AtomicU64,
    counters: Counters,
    warm_share: f64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The node's block cache. Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct Cache(Arc<Inner>);

impl Cache {
    /// A cache over `blob`, with an NVMe tier on `device` when one is given. Refuses to start
    /// when the managed pages cannot be locked and `settings.pages` requires it.
    pub fn new(
        blob: Blob,
        device: Option<Arc<dyn BlockDevice>>,
        settings: &CacheSettings,
    ) -> Result<Self, CacheError> {
        let pools = settings.ram_data_bytes + settings.ram_meta_bytes;
        if settings.pages.arena_bytes < pools {
            return Err(CacheError::ArenaTooSmall {
                arena: settings.pages.arena_bytes,
                pools,
            });
        }
        let pages = Pages::new(&settings.pages)?;
        let nvme = device.map(|d| Mutex::new(Nvme::open(d, &settings.nvme)));
        Ok(Self(Arc::new(Inner {
            blob,
            ram: Ram::new(
                settings.ram_data_bytes,
                settings.ram_meta_bytes,
                settings.ram_shards,
            ),
            pages,
            nvme,
            inflight: Mutex::new(BTreeMap::new()),
            next_fetch: AtomicU64::new(0),
            counters: Counters::default(),
            warm_share: settings.warm_share,
        })))
    }

    /// The handle for one immutable object of `len` bytes, if known.
    pub fn object(&self, key: ObjectKey, len: Option<u64>, class: CacheClass) -> CachedObject {
        let known = OnceLock::new();
        if let Some(len) = len {
            let _ = known.set(len);
        }
        CachedObject {
            cache: self.clone(),
            hash: object_hash(&key),
            key,
            len: Arc::new(known),
            class,
            priority: Priority::Foreground,
            verify: None,
        }
    }

    /// The client this cache fetches through.
    pub fn blob(&self) -> &Blob {
        &self.0.blob
    }

    /// The counters now.
    pub fn stats(&self) -> CacheStats {
        let c = &self.0.counters;
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        CacheStats {
            ram_hits: load(&c.ram_hits),
            nvme_hits: load(&c.nvme_hits),
            misses: load(&c.misses),
            joined: load(&c.joined),
            refused: load(&c.refused),
            revoked: load(&c.revoked),
            page_bytes: self.0.pages.used_bytes() as u64,
            overflow_bytes: self.0.pages.overflow().0,
            overflow_blocks: self.0.pages.overflow().1,
            kept_workspaces: self.0.pages.kept() as u64,
            nvme: self
                .0
                .nvme
                .as_ref()
                .map(|n| lock(n).stats.clone())
                .unwrap_or_default(),
            nvme_admitting: self.0.nvme.as_ref().is_some_and(|n| !lock(n).disabled()),
        }
    }

    /// Bytes in RAM now: (data, metadata).
    pub fn ram_bytes(&self) -> (usize, usize) {
        self.0.ram.bytes()
    }

    /// Seal the NVMe tier's open region, so a restart keeps it.
    pub fn shutdown(&self) {
        if let Some(n) = &self.0.nvme {
            lock(n).seal();
        }
    }

    /// Whether the block is in RAM or on NVMe, without counting a hit.
    pub fn resident(&self, key: &BlockKey) -> bool {
        let hash = key.hash64();
        self.0.ram.contains(key, hash)
            || self.0.nvme.as_ref().is_some_and(|n| lock(n).contains(hash))
    }

    fn nvme_get(&self, key: &BlockKey, hash: u64) -> Option<Bytes> {
        let nvme = self.0.nvme.as_ref()?;
        let found = lock(nvme).lookup(hash, key)?;
        match found {
            Found::Buffered(body) => Some(body),
            Found::Device {
                at,
                len,
                region,
                off,
            } => {
                let dev = lock(nvme).device();
                let out = Nvme::read(&*dev, at, len, key);
                if out.is_none() {
                    lock(nvme).corrupt(hash, region, off);
                }
                out
            }
        }
    }

    fn admit(&self, key: &BlockKey, hash: u64, bytes: &Bytes, class: CacheClass, to: Admit) {
        if to == Admit::Nothing {
            return;
        }
        if let Some(nvme) = &self.0.nvme {
            lock(nvme).insert(key, hash, class, bytes);
        }
        if to == Admit::Raw {
            self.0.ram.insert(key.clone(), hash, bytes.clone(), class);
        }
    }

    /// The block for `key`: RAM, NVMe, or one shared GET.
    pub(crate) async fn read(
        &self,
        key: BlockKey,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
    ) -> Result<Bytes, BlobError> {
        self.read_as(key, class, priority, verify, Admit::Raw).await
    }

    async fn read_as(
        &self,
        key: BlockKey,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
        to: Admit,
    ) -> Result<Bytes, BlobError> {
        let hash = key.hash64();
        let c = &self.0.counters;
        if to == Admit::Raw
            && let Some(b) = self.0.ram.get(&key, hash)
        {
            c.ram_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(b);
        }
        if let Some(b) = self.nvme_get(&key, hash) {
            c.nvme_hits.fetch_add(1, Ordering::Relaxed);
            if to == Admit::Raw {
                self.0.ram.insert(key, hash, b.clone(), class);
            }
            return Ok(b);
        }
        c.misses.fetch_add(1, Ordering::Relaxed);
        let (fetch, joined) = self.join_or_start(key, hash, class, priority, verify.clone(), to);
        let out = fetch.await;
        match (out, verify) {
            // A joiner checks with its own verifier: the fetch it joined may have had none.
            (Ok(bytes), Some(v)) if joined && !v(&bytes) => {
                c.refused.fetch_add(1, Ordering::Relaxed);
                Err(BlobError::Integrity(
                    "joined fetch failed verification".into(),
                ))
            }
            (out, _) => out,
        }
    }

    /// The fetch in flight for `key`, or a new one. A foreground reader never joins a
    /// background fetch, which may wait on the budget without bound: it starts its own, which
    /// takes the entry.
    fn join_or_start(
        &self,
        key: BlockKey,
        hash: u64,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
        to: Admit,
    ) -> (Fetch, bool) {
        let mut inflight = lock(&self.0.inflight);
        let entry = (key, to);
        if let Some(p) = inflight.get(&entry)
            && (p.priority == priority || priority == Priority::Background)
            && let Some(f) = p.fetch.upgrade()
        {
            self.0.counters.joined.fetch_add(1, Ordering::Relaxed);
            return (f, true);
        }
        let id = self.0.next_fetch.fetch_add(1, Ordering::Relaxed);
        let leave = Leave {
            cache: self.clone(),
            key: entry.0.clone(),
            to,
            id,
        };
        let f = self
            .clone()
            .fetch(leave, hash, class, priority, verify, to)
            .boxed()
            .shared();
        let pending = Pending {
            id,
            priority,
            fetch: f.downgrade().expect("a fresh Shared has not completed"),
        };
        inflight.insert(entry, pending);
        (f, false)
    }

    async fn fetch(
        self,
        leave: Leave,
        hash: u64,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
        to: Admit,
    ) -> Result<Bytes, BlobError> {
        let key = &leave.key;
        let range = ByteRange::span(key.offset, key.len);
        let out = match range {
            Ok(range) => self
                .0
                .blob
                .get(&key.object, range, priority)
                .await
                .map(|g| g.bytes),
            Err(e) => Err(e),
        };
        let out = match out {
            Ok(bytes) if verify.as_ref().is_some_and(|v| !v(&bytes)) => {
                self.0.counters.refused.fetch_add(1, Ordering::Relaxed);
                Err(BlobError::Integrity(format!(
                    "{} at {} failed verification",
                    key.object, key.offset
                )))
            }
            Ok(bytes) => {
                self.admit(key, hash, &bytes, class, to);
                Ok(bytes)
            }
            Err(e) => Err(e),
        };
        drop(leave);
        out
    }

    /// Fetch every range of `plan` that is not resident, onto NVMe (RAM fills from reads,
    /// raw or decoded), at background priority, at most
    /// `concurrency` at a time, stopping once the fetched bytes would pass the warming cap.
    /// Each block is checked by `verify` before it is admitted, as a reader's would be.
    pub async fn warm(
        &self,
        plan: &[(ObjectKey, u64, u32)],
        class: CacheClass,
        concurrency: usize,
        verify: Option<Verifier>,
    ) -> WarmReport {
        let capacity = self
            .0
            .nvme
            .as_ref()
            .map_or(self.0.ram.capacity(), |n| lock(n).capacity() as usize);
        let cap = (capacity as f64 * self.0.warm_share) as u64;
        let mut report = WarmReport::default();
        let mut todo = Vec::new();
        let mut planned = 0u64;
        for (object, offset, len) in plan {
            let key = BlockKey::new(object.clone(), *offset, *len);
            if self.resident(&key) {
                report.resident += 1;
            } else if planned + u64::from(*len) > cap {
                report.capped += 1;
            } else {
                planned += u64::from(*len);
                todo.push(key);
            }
        }
        let to = if self.0.nvme.is_some() {
            Admit::NvmeOnly
        } else {
            Admit::Raw
        };
        let mut stream = futures_util::stream::iter(todo.into_iter().map(|key| {
            let cache = self.clone();
            let verify = verify.clone();
            async move {
                cache
                    .read_as(key, class, Priority::Background, verify, to)
                    .await
            }
        }))
        .buffer_unordered(concurrency.max(1));
        while let Some(out) = stream.next().await {
            match out {
                Ok(b) => {
                    report.fetched += 1;
                    report.bytes += b.len() as u64;
                }
                Err(_) => report.failed += 1,
            }
        }
        report
    }
}

/// What a warming pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WarmReport {
    /// Ranges fetched.
    pub fetched: u64,
    /// Bytes fetched.
    pub bytes: u64,
    /// Ranges already resident, skipped.
    pub resident: u64,
    /// Ranges skipped because the cap was reached.
    pub capped: u64,
    /// Ranges whose fetch failed.
    pub failed: u64,
}

mod decoded;
mod object;
mod revoke;
#[cfg(test)]
mod revoke_tests;

pub use object::{CachedObject, MAX_COALESCED_SPAN};

#[cfg(test)]
mod tests;
