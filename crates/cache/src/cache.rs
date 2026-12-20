//! [`Cache`]: RAM, then NVMe, then one GET through [`Blob`], with concurrent misses of one block
//! sharing that GET. [`CachedObject`] is the handle a reader holds for one immutable object.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use bytes::Bytes;
use futures_util::future::{BoxFuture, Shared, WeakShared, join_all};
use futures_util::{FutureExt, StreamExt};
use pscale_blob::{Blob, BlobError, ByteRange, ObjectKey, Priority};

use crate::nvme::{Found, Nvme, NvmeSettings, NvmeStats};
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
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            ram_data_bytes: 4 << 30,
            ram_meta_bytes: 1 << 30,
            ram_shards: 64,
            nvme: NvmeSettings::default(),
            warm_share: 0.5,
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
    /// Fetched blocks a caller's verifier refused.
    pub refused: u64,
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
    id: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        let mut inflight = lock(&self.cache.0.inflight);
        if inflight.get(&self.key).is_some_and(|p| p.id == self.id) {
            inflight.remove(&self.key);
        }
    }
}

/// Checks a fetched block before it is admitted, as the SST reader checks a block's CRC32C.
pub type Verifier = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;

struct Inner {
    blob: Blob,
    ram: Ram,
    nvme: Option<Mutex<Nvme>>,
    inflight: Mutex<BTreeMap<BlockKey, Pending>>,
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
    /// A cache over `blob`, with an NVMe tier on `device` when one is given.
    pub fn new(blob: Blob, device: Option<Arc<dyn BlockDevice>>, settings: &CacheSettings) -> Self {
        let nvme = device.map(|d| Mutex::new(Nvme::open(d, &settings.nvme)));
        Self(Arc::new(Inner {
            blob,
            ram: Ram::new(
                settings.ram_data_bytes,
                settings.ram_meta_bytes,
                settings.ram_shards,
            ),
            nvme,
            inflight: Mutex::new(BTreeMap::new()),
            next_fetch: AtomicU64::new(0),
            counters: Counters::default(),
            warm_share: settings.warm_share,
        }))
    }

    /// The handle for one immutable object of `len` bytes, if known.
    pub fn object(&self, key: ObjectKey, len: Option<u64>, class: CacheClass) -> CachedObject {
        let known = OnceLock::new();
        if let Some(len) = len {
            let _ = known.set(len);
        }
        CachedObject {
            cache: self.clone(),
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

    fn admit(&self, key: &BlockKey, hash: u64, bytes: &Bytes, class: CacheClass) {
        if let Some(nvme) = &self.0.nvme {
            lock(nvme).insert(key, hash, class, bytes);
        }
        self.0.ram.insert(key.clone(), hash, bytes.clone(), class);
    }

    /// The block for `key`: RAM, NVMe, or one shared GET.
    pub(crate) async fn read(
        &self,
        key: BlockKey,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
    ) -> Result<Bytes, BlobError> {
        let hash = key.hash64();
        let c = &self.0.counters;
        if let Some(b) = self.0.ram.get(&key, hash) {
            c.ram_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(b);
        }
        if let Some(b) = self.nvme_get(&key, hash) {
            c.nvme_hits.fetch_add(1, Ordering::Relaxed);
            self.0.ram.insert(key, hash, b.clone(), class);
            return Ok(b);
        }
        c.misses.fetch_add(1, Ordering::Relaxed);
        let (fetch, joined) = self.join_or_start(key, hash, class, priority, verify.clone());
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
    ) -> (Fetch, bool) {
        let mut inflight = lock(&self.0.inflight);
        if let Some(p) = inflight.get(&key)
            && (p.priority == priority || priority == Priority::Background)
            && let Some(f) = p.fetch.upgrade()
        {
            self.0.counters.joined.fetch_add(1, Ordering::Relaxed);
            return (f, true);
        }
        let id = self.0.next_fetch.fetch_add(1, Ordering::Relaxed);
        let leave = Leave {
            cache: self.clone(),
            key: key.clone(),
            id,
        };
        let f = self
            .clone()
            .fetch(leave, hash, class, priority, verify)
            .boxed()
            .shared();
        let pending = Pending {
            id,
            priority,
            fetch: f.downgrade().expect("a fresh Shared has not completed"),
        };
        inflight.insert(key, pending);
        (f, false)
    }

    async fn fetch(
        self,
        leave: Leave,
        hash: u64,
        class: CacheClass,
        priority: Priority,
        verify: Option<Verifier>,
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
                self.admit(key, hash, &bytes, class);
                Ok(bytes)
            }
            Err(e) => Err(e),
        };
        drop(leave);
        out
    }

    /// Fetch every range of `plan` that is not resident, at background priority, at most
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
        let mut stream = futures_util::stream::iter(todo.into_iter().map(|key| {
            let cache = self.clone();
            let verify = verify.clone();
            async move { cache.read(key, class, Priority::Background, verify).await }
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

/// One immutable object, read through the cache.
#[derive(Clone)]
pub struct CachedObject {
    cache: Cache,
    key: ObjectKey,
    len: Arc<OnceLock<u64>>,
    class: CacheClass,
    priority: Priority,
    verify: Option<Verifier>,
}

impl CachedObject {
    /// The same object, cached as `class`.
    pub fn with_class(mut self, class: CacheClass) -> Self {
        self.class = class;
        self
    }

    /// The same object, fetched at `priority`.
    pub fn with_priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    /// The same object, with each fetched range checked by `verify` before it is admitted.
    /// It runs on misses (and on a fetch this reader joins), not on hits: a block admitted by a
    /// reader without a verifier is served unchecked. Every reader of an object therefore uses
    /// the same verifier, or the format re-checks its own CRC on every read.
    pub fn with_verifier(mut self, verify: Verifier) -> Self {
        self.verify = Some(verify);
        self
    }

    /// The object's key.
    pub fn key(&self) -> &ObjectKey {
        &self.key
    }

    /// The object's length, once known.
    pub fn object_len(&self) -> Option<u64> {
        self.len.get().copied()
    }

    /// `len` bytes from `offset` (fewer at the object's end).
    pub async fn read_range(&self, offset: u64, len: u32) -> Result<Bytes, BlobError> {
        let key = BlockKey::new(self.key.clone(), offset, len);
        self.cache
            .read(key, self.class, self.priority, self.verify.clone())
            .await
    }

    /// The last `len` bytes. With the length known this is a ranged read, cached like any
    /// other; otherwise one suffix GET learns the length and caches the bytes at their offset.
    pub async fn read_suffix(&self, len: u32) -> Result<Bytes, BlobError> {
        if let Some(size) = self.object_len() {
            let start = size.saturating_sub(u64::from(len));
            return self.read_range(start, (size - start) as u32).await;
        }
        let got = self
            .cache
            .0
            .blob
            .get(&self.key, ByteRange::suffix(len)?, self.priority)
            .await?;
        let _ = self.len.set(got.object_len);
        let key = BlockKey::new(self.key.clone(), got.offset, got.bytes.len() as u32);
        if self.verify.as_ref().is_some_and(|v| !v(&got.bytes)) {
            self.cache
                .0
                .counters
                .refused
                .fetch_add(1, Ordering::Relaxed);
            return Err(BlobError::Integrity(format!(
                "suffix of {} failed verification",
                self.key
            )));
        }
        if !got.bytes.is_empty() {
            self.cache.admit(&key, key.hash64(), &got.bytes, self.class);
        }
        Ok(got.bytes)
    }

    /// Several ranges at once: each a cached read, the misses fetched in parallel.
    pub async fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<Bytes>, BlobError> {
        join_all(ranges.iter().map(|(o, l)| self.read_range(*o, *l)))
            .await
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests;
