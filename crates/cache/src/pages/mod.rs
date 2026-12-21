//! Managed pages: the only place the cache keeps a decoded (decrypted, decompressed) block.
//!
//! A decoded block lives in whole pages of a locked, non-dumpable [`Arena`], or, when the arena
//! has no run that fits, in a mapping of its own locked the same way. A reader gets it as
//! `Bytes` whose owner is the page: clones share it, and the last one dropped zeroes the pages
//! before they are reused. Every page is tagged with its database and the revocation generation
//! its decode started under, so [`Cache::revoke`](crate::Cache::revoke) can tell a decode that
//! raced it, and count the pages readers still hold.

mod arena;

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use memmap2::MmapMut;
use pscale_blob::BlobError;
use zeroize::Zeroize;

pub use arena::PAGE;
use arena::{Arena, Locker, Run};

/// Whether managed pages must be locked in RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageLock {
    /// Locked, or the cache refuses to start (production).
    Required,
    /// Locked where the process may, unlocked otherwise (development and tests only).
    AllowUnlocked,
}

/// The managed pages' size and locking: node-local settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageSettings {
    /// Bytes of the arena: the RAM tier's pools plus room for pages readers hold after they
    /// left the cache and for decodes in flight. At least the pools, or the cache refuses to
    /// start.
    pub arena_bytes: usize,
    /// Bytes of decoded blocks the arena could not fit, each in a locked mapping of its own, at
    /// most; past it a decode is refused with `PagesExhausted`. The process's memlock limit
    /// must cover `arena_bytes` plus this.
    pub overflow_bytes: usize,
    /// Whether the pages must be locked.
    pub lock: PageLock,
}

impl Default for PageSettings {
    fn default() -> Self {
        // The default RAM pools (4 GiB data, 1 GiB metadata) plus 1/8.
        Self {
            arena_bytes: (5 << 30) + (5 << 27),
            overflow_bytes: 256 << 20,
            lock: PageLock::Required,
        }
    }
}

/// Why the cache could not start.
#[derive(Debug)]
pub enum CacheError {
    /// The page arena could not be locked in RAM and `PageLock::Required` was set; raise the
    /// process's `RLIMIT_MEMLOCK` (systemd `LimitMEMLOCK`) to at least `arena_bytes` plus
    /// `overflow_bytes`.
    PagesNotLocked(io::Error),
    /// The page arena could not be mapped.
    Map(io::Error),
    /// `arena_bytes` is smaller than the RAM pools that keep decoded entries in it.
    ArenaTooSmall {
        /// The arena asked for.
        arena: usize,
        /// The RAM pools.
        pools: usize,
    },
}

impl std::fmt::Display for CacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PagesNotLocked(e) => write!(f, "managed pages cannot be locked in RAM: {e}"),
            Self::Map(e) => write!(f, "managed pages cannot be mapped: {e}"),
            Self::ArenaTooSmall { arena, pools } => write!(
                f,
                "a page arena of {arena} bytes cannot hold RAM pools of {pools} bytes"
            ),
        }
    }
}

impl std::error::Error for CacheError {}

/// What [`Cache::revoke`](crate::Cache::revoke) did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RevokeReport {
    /// The database revoked.
    pub db: u64,
    /// The revocation's generation: pages of `db` decoded under an earlier one are revoked.
    pub generation: u64,
    /// Decoded entries of `db` the cache dropped.
    pub unlinked_entries: u64,
    /// Their bytes.
    pub unlinked_bytes: u64,
    /// Pages of `db` still held (by readers, or by decodes that will now fail) when revoke
    /// returned. Each is zeroed when its last holder drops it.
    pub pinned: u64,
}

#[derive(Default)]
struct Epochs {
    generation: u64,
    /// The generation of each database's last revocation, kept while a decode older than it
    /// is in flight.
    revoked: BTreeMap<u64, u64>,
    /// Decodes in flight, by the generation they started under.
    inflight: BTreeMap<u64, u32>,
    /// Decodes in flight, by (database, generation): a decode older than a revocation counts
    /// as held until it ends.
    tickets: BTreeMap<(u64, u64), u32>,
}

impl Epochs {
    fn prune(&mut self) {
        let oldest = self.inflight.keys().next().copied().unwrap_or(u64::MAX);
        self.revoked.retain(|_, g| *g > oldest);
    }
}

struct Inner {
    arena: Arc<Arena>,
    lock: PageLock,
    overflow_cap: usize,
    /// Bytes and blocks in mappings of their own.
    overflow_bytes: AtomicU64,
    overflow_blocks: AtomicU64,
    epochs: Mutex<Epochs>,
    /// Live pages by (db, generation).
    live: Mutex<BTreeMap<(u64, u64), u64>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The node's managed pages. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Pages(Arc<Inner>);

impl Pages {
    /// Map (and lock, as `settings` asks) the arena.
    pub fn new(settings: &PageSettings) -> Result<Self, CacheError> {
        Self::with_locker(settings, &|m: &MmapMut| m.lock())
    }

    /// As [`Pages::new`], locking with `lock` (tests make it fail).
    pub fn with_locker(settings: &PageSettings, lock: &Locker) -> Result<Self, CacheError> {
        let arena = match Arena::new(settings.arena_bytes, Some(lock)) {
            Ok(a) => a,
            Err(e) if settings.lock == PageLock::Required => {
                return Err(CacheError::PagesNotLocked(e));
            }
            Err(_) => Arena::new(settings.arena_bytes, None).map_err(CacheError::Map)?,
        };
        Ok(Self(Arc::new(Inner {
            arena: Arc::new(arena),
            lock: settings.lock,
            overflow_cap: settings.overflow_bytes,
            overflow_bytes: AtomicU64::new(0),
            overflow_blocks: AtomicU64::new(0),
            epochs: Mutex::new(Epochs::default()),
            live: Mutex::new(BTreeMap::new()),
        })))
    }

    /// Whether the arena is locked in RAM.
    pub fn locked(&self) -> bool {
        self.0.arena.locked()
    }

    /// Bytes of managed pages in use: the arena's runs and the mappings of their own.
    pub fn used_bytes(&self) -> usize {
        self.0.arena.used() as usize * PAGE + self.overflow().0 as usize
    }

    /// Bytes and blocks in mappings of their own (blocks the arena could not fit).
    pub fn overflow(&self) -> (u64, u64) {
        (
            self.0.overflow_bytes.load(Ordering::Relaxed),
            self.0.overflow_blocks.load(Ordering::Relaxed),
        )
    }

    /// Start a decode for `db`: the ticket says which revocations it may not outlive.
    pub fn begin(&self, db: u64) -> Ticket {
        let mut e = lock(&self.0.epochs);
        let generation = e.generation;
        *e.inflight.entry(generation).or_default() += 1;
        *e.tickets.entry((db, generation)).or_default() += 1;
        Ticket {
            pages: self.clone(),
            db,
            generation,
        }
    }

    /// Whether no revocation of the ticket's database came after it began. Called under the
    /// shard lock of the insert it guards, so a revoke's sweep of that shard either comes after
    /// the insert (and removes it) or bumped the generation first (and this says no).
    pub fn valid(&self, ticket: &Ticket) -> bool {
        lock(&self.0.epochs)
            .revoked
            .get(&ticket.db)
            .is_none_or(|g| *g <= ticket.generation)
    }

    /// Revoke `db`: every decode that began before now is invalid. Returns the generation.
    pub fn bump(&self, db: u64) -> u64 {
        let mut e = lock(&self.0.epochs);
        e.generation += 1;
        let g = e.generation;
        e.revoked.insert(db, g);
        e.prune();
        g
    }

    /// Pages of `db` decoded under a generation before `generation` and still alive, plus
    /// decodes of `db` begun before it and still running (each may yet write plaintext).
    pub fn pinned(&self, db: u64, generation: u64) -> u64 {
        let decoding: u64 = lock(&self.0.epochs)
            .tickets
            .range((db, 0)..(db, generation))
            .map(|(_, n)| u64::from(*n))
            .sum();
        let pages: u64 = lock(&self.0.live)
            .range((db, 0)..(db, generation))
            .map(|(_, n)| *n)
            .sum();
        decoding + pages
    }

    fn alloc(&self, ticket: &Ticket, len: usize) -> Result<Page, BlobError> {
        let pages = len.div_ceil(PAGE);
        let body = if pages == 0 {
            Body::Empty
        } else if let Some(run) = u32::try_from(pages)
            .ok()
            .and_then(|p| self.0.arena.alloc(p))
        {
            Body::Arena(run)
        } else {
            Body::Mapped(self.map_own(pages * PAGE)?)
        };
        *lock(&self.0.live)
            .entry((ticket.db, ticket.generation))
            .or_default() += 1;
        Ok(Page {
            body,
            len,
            db: ticket.db,
            generation: ticket.generation,
            pages: self.clone(),
        })
    }

    /// A mapping of its own for a block the arena cannot fit, locked as the arena is.
    /// The bytes are reserved against the cap before the mapping is made, and released if it
    /// fails, so concurrent decodes never pass the cap together.
    fn map_own(&self, bytes: usize) -> Result<MmapMut, BlobError> {
        let p = &self.0;
        let held = p.overflow_bytes.fetch_add(bytes as u64, Ordering::Relaxed) as usize;
        if held + bytes > p.overflow_cap {
            p.overflow_bytes.fetch_sub(bytes as u64, Ordering::Relaxed);
            return Err(BlobError::PagesExhausted);
        }
        let mapped = self.lock_own(bytes);
        match &mapped {
            Ok(_) => {
                p.overflow_blocks.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                p.overflow_bytes.fetch_sub(bytes as u64, Ordering::Relaxed);
            }
        }
        mapped
    }

    fn lock_own(&self, bytes: usize) -> Result<MmapMut, BlobError> {
        let map = MmapMut::map_anon(bytes).map_err(|e| BlobError::Refused(e.to_string()))?;
        if self.0.arena.locked() {
            map.lock().map_err(|e| BlobError::Refused(e.to_string()))?;
        } else if self.0.lock == PageLock::Required {
            return Err(BlobError::Refused("managed pages are not locked".into()));
        }
        #[cfg(target_os = "linux")]
        map.advise(memmap2::Advice::DontDump)
            .map_err(|e| BlobError::Refused(e.to_string()))?;
        Ok(map)
    }

    /// Where the arena starts, for tests.
    #[cfg(test)]
    pub fn arena_base(&self) -> usize {
        self.0.arena.base()
    }

    /// Free runs of the arena, for tests.
    #[cfg(test)]
    pub fn free_runs(&self) -> Vec<(u32, u32)> {
        self.0.arena.free_runs()
    }
}

/// One decode's claim on a revocation generation; dropping it ends the claim.
pub(crate) struct Ticket {
    pages: Pages,
    db: u64,
    generation: u64,
}

impl Ticket {
    /// The database the decode is for.
    pub fn db(&self) -> u64 {
        self.db
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut e = lock(&self.pages.0.epochs);
        let k = (self.db, self.generation);
        if let Some(n) = e.tickets.get_mut(&k) {
            *n -= 1;
            if *n == 0 {
                e.tickets.remove(&k);
            }
        }
        if let Some(n) = e.inflight.get_mut(&self.generation) {
            *n -= 1;
            if *n == 0 {
                e.inflight.remove(&self.generation);
                e.prune();
            }
        }
    }
}

enum Body {
    Empty,
    Arena(Run),
    Mapped(MmapMut),
}

/// A decoded block in managed pages. As the owner of a `Bytes`, it is dropped with the last
/// clone, and zeroes its pages then.
pub(crate) struct Page {
    body: Body,
    len: usize,
    db: u64,
    generation: u64,
    pages: Pages,
}

impl Page {
    fn all_mut(&mut self) -> &mut [u8] {
        match &mut self.body {
            Body::Empty => &mut [],
            Body::Arena(run) => run.bytes_mut(),
            Body::Mapped(map) => map,
        }
    }

    /// The bytes a decoder fills.
    fn fill(&mut self) -> &mut [u8] {
        let len = self.len;
        &mut self.all_mut()[..len]
    }
}

impl AsRef<[u8]> for Page {
    fn as_ref(&self) -> &[u8] {
        let all: &[u8] = match &self.body {
            Body::Empty => &[],
            Body::Arena(run) => run.bytes(),
            Body::Mapped(map) => map,
        };
        &all[..self.len]
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.all_mut().zeroize();
        if let Body::Mapped(m) = &self.body {
            let p = &self.pages.0;
            p.overflow_bytes
                .fetch_sub(m.len() as u64, Ordering::Relaxed);
            p.overflow_blocks.fetch_sub(1, Ordering::Relaxed);
        }
        let mut live = lock(&self.pages.0.live);
        let k = (self.db, self.generation);
        if let Some(n) = live.get_mut(&k) {
            *n -= 1;
            if *n == 0 {
                live.remove(&k);
            }
        }
    }
}

/// Where a decoder writes a block's plaintext: pages it asks for here, never the heap.
pub struct PageSink<'a> {
    pages: &'a Pages,
    ticket: &'a Ticket,
    out: Option<Page>,
    scratch: Option<Page>,
    offset: u64,
}

impl<'a> PageSink<'a> {
    pub(crate) fn new(pages: &'a Pages, ticket: &'a Ticket) -> Self {
        Self {
            pages,
            ticket,
            out: None,
            scratch: None,
            offset: 0,
        }
    }

    /// The sink for the block at `offset` of its object.
    pub(crate) fn at(mut self, offset: u64) -> Self {
        self.offset = offset;
        self
    }

    /// Where the block starts in its object (a decoder may bind it into an AEAD's AAD).
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// `len` zero bytes of managed scratch space alone, for a decoder that learns the block's
    /// decoded length only from an intermediate plaintext (a decrypted block). Zeroed when
    /// the decode ends; asking again replaces it.
    pub fn scratch(&mut self, len: usize) -> Result<&mut [u8], BlobError> {
        self.scratch = None;
        let s = self.scratch.insert(self.pages.alloc(self.ticket, len)?);
        Ok(s.fill())
    }

    /// `len` zero bytes for the block, beside the scratch [`PageSink::scratch`] gave, as it
    /// was left (empty if none was asked for). Asking again replaces the block's bytes only.
    pub fn alloc_keeping_scratch(
        &mut self,
        len: usize,
    ) -> Result<(&mut [u8], &mut [u8]), BlobError> {
        self.out = None;
        let out = self.out.insert(self.pages.alloc(self.ticket, len)?);
        let s = match &mut self.scratch {
            Some(s) => s.fill(),
            None => &mut [],
        };
        Ok((out.fill(), s))
    }

    /// `len` zero bytes in managed pages for the decoded block. Asking again replaces (and
    /// zeroes) what was given before.
    pub fn alloc(&mut self, len: usize) -> Result<&mut [u8], BlobError> {
        self.out = None;
        let page = self.out.insert(self.pages.alloc(self.ticket, len)?);
        Ok(page.fill())
    }

    /// `len` bytes for the block and `scratch` bytes of managed scratch space (an intermediate
    /// plaintext, such as a decrypted block before decompression), zeroed when the decode ends.
    pub fn alloc_with_scratch(
        &mut self,
        len: usize,
        scratch: usize,
    ) -> Result<(&mut [u8], &mut [u8]), BlobError> {
        self.out = None;
        self.scratch = None;
        let out = self.pages.alloc(self.ticket, len)?;
        let s = self.pages.alloc(self.ticket, scratch)?;
        let out = self.out.insert(out);
        let s = self.scratch.insert(s);
        Ok((out.fill(), s.fill()))
    }

    /// The decoded block, as `Bytes` owned by its pages; empty if the decoder asked for none.
    pub(crate) fn finish(mut self) -> Result<Bytes, BlobError> {
        let page = match self.out.take() {
            Some(p) => p,
            None => self.pages.alloc(self.ticket, 0)?,
        };
        Ok(Bytes::from_owner(page))
    }
}

#[cfg(test)]
mod tests;
