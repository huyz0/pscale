//! Spans: plaintext that its holder keeps as long as it wants, such as the files of a search
//! index, in locked, non-dumpable memory of its own, apart from the arena of decoded blocks.
//!
//! A [`Span`] is contiguous whatever its size. It is taken under a [`Grant`], which ends when the
//! database is revoked: no more spans, and whoever fills or publishes one finds out by
//! [`Grant::check`]. A span is zeroed when it is dropped, before its memory serves another.

use std::sync::{Arc, Mutex, Weak};

use memmap2::{Advice, MmapMut};
use pscale_blob::BlobError;

use super::arena::{Arena, PAGE, Run};
use super::{PageLock, Pages, Ticket, lock, lock_kept, wipe};

/// Spans shorter than this share a mapping: a process may have some 65,000 of them.
const SHARED: usize = 4 << 20;
/// The size of such a mapping.
const EXTENT: usize = 32 << 20;

/// The mappings spans live in.
#[derive(Default)]
struct Mapped {
    /// Bytes of the spans with a mapping of their own.
    own: usize,
    /// The shared mappings that spans still use.
    extents: Vec<Weak<Arena>>,
    /// The newest one, kept while it is empty so that the next span finds it.
    last: Option<Arc<Arena>>,
}

impl Mapped {
    /// The bytes mapped, whether spans fill them or not.
    fn bytes(&mut self) -> usize {
        self.extents.retain(|e| e.strong_count() > 0);
        let live = self.extents.iter().filter_map(Weak::upgrade);
        self.own + live.map(|e| e.bytes()).sum::<usize>()
    }
}

/// The node's spans.
pub(super) struct Spans {
    cap: usize,
    lock: PageLock,
    mapped: Mutex<Mapped>,
}

enum Body {
    Empty,
    Shared(Run),
    Own(MmapMut),
}

impl Spans {
    pub fn new(cap: usize, lock: PageLock) -> Self {
        Spans {
            cap,
            lock,
            mapped: Mutex::new(Mapped::default()),
        }
    }

    fn body(&self, len: usize) -> Result<Body, BlobError> {
        let pages = len.div_ceil(PAGE);
        let bytes = pages.checked_mul(PAGE).filter(|b| *b <= self.cap);
        let bytes = bytes.ok_or(BlobError::PagesExhausted)?;
        if pages == 0 {
            return Ok(Body::Empty);
        }
        let mut mapped = lock(&self.mapped);
        if bytes < SHARED {
            // `last` is in `extents` too, and the newest is the likeliest to have room.
            let extents = mapped.extents.iter().rev().filter_map(Weak::upgrade);
            if let Some(run) = { extents }.find_map(|e| e.alloc(pages as u32)) {
                return Ok(Body::Shared(run));
            }
            let left = self.cap - mapped.bytes().min(self.cap);
            if left < bytes {
                return Err(BlobError::PagesExhausted);
            }
            let extent = Arc::new(self.extent(EXTENT.min(left))?);
            let run = extent.alloc(pages as u32);
            mapped.extents.push(Arc::downgrade(&extent));
            mapped.last = Some(extent);
            return run.map(Body::Shared).ok_or(BlobError::PagesExhausted);
        }
        if mapped.bytes() + bytes > self.cap {
            // An empty shared mapping makes way.
            mapped.last.take_if(|e| e.used() == 0);
            if mapped.bytes() + bytes > self.cap {
                return Err(BlobError::PagesExhausted);
            }
        }
        mapped.own += bytes;
        // Locking a large one takes a while: others need not wait for it.
        drop(mapped);
        let map = self.map(bytes);
        if map.is_err() {
            lock(&self.mapped).own -= bytes;
        }
        map.map(Body::Own)
    }

    /// A shared mapping, locked as `lock` asks.
    fn extent(&self, bytes: usize) -> Result<Arena, BlobError> {
        let refused = |e: std::io::Error| BlobError::Refused(e.to_string());
        let locker = |m: &MmapMut| {
            huge(m);
            m.lock()
        };
        match Arena::new(bytes, Some(&locker)) {
            Err(_) if self.lock == PageLock::AllowUnlocked => {
                Arena::new(bytes, None).map_err(refused)
            }
            made => made.map_err(refused),
        }
    }

    fn map(&self, bytes: usize) -> Result<MmapMut, BlobError> {
        let refused = |e: std::io::Error| BlobError::Refused(e.to_string());
        let map = MmapMut::map_anon(bytes).map_err(refused)?;
        huge(&map);
        lock_kept(map.lock(), self.lock)?;
        #[cfg(target_os = "linux")]
        map.advise(Advice::DontDump).map_err(refused)?;
        Ok(map)
    }
}

/// Asks for 2 MiB pages: fewer faults to fill it, fewer TLB misses to search it. Refused where
/// the kernel has none, which changes nothing else.
fn huge(map: &MmapMut) {
    #[cfg(target_os = "linux")]
    let _ = map.advise(Advice::HugePage);
    #[cfg(not(target_os = "linux"))]
    let _ = map;
}

/// Leave to keep plaintext of one database in spans, until it is revoked. Clones are the same
/// grant; [`Cache::revoke`](crate::Cache::revoke) counts it as held until the last one and every span of it is gone.
#[derive(Clone)]
pub struct Grant(Arc<Ticket>);

impl Grant {
    pub(crate) fn new(ticket: Ticket) -> Self {
        Grant(Arc::new(ticket))
    }

    /// The database.
    pub fn db(&self) -> u64 {
        self.0.db()
    }

    /// Fails once the database was revoked after the grant was given, also if it was granted
    /// again since: what is under this grant goes, and a new one is asked for.
    pub fn check(&self) -> Result<(), BlobError> {
        if self.0.pages.valid(&self.0) {
            Ok(())
        } else {
            Err(BlobError::Revoked)
        }
    }

    /// `len` zero bytes. Refused with `PagesExhausted` when the spans have no more room, and
    /// after a revocation.
    pub fn span(&self, len: usize) -> Result<Span, BlobError> {
        self.check()?;
        Ok(Span {
            body: self.0.pages.0.spans.body(len)?,
            len,
            grant: self.clone(),
        })
    }
}

impl Grant {
    /// Counts `bytes` as those of a span, for plaintext that the caller keeps in locked memory of its
    /// own. Refused as [`Grant::span`] is.
    pub fn reserve(&self, bytes: usize) -> Result<Reserved, BlobError> {
        self.check()?;
        let spans = &self.0.pages.0.spans;
        let mut mapped = lock(&spans.mapped);
        let fits = |mapped: &mut Mapped| {
            let all = mapped.bytes().checked_add(bytes);
            all.is_some_and(|all| all <= spans.cap)
        };
        if !fits(&mut mapped) {
            mapped.last.take_if(|e| e.used() == 0);
            if !fits(&mut mapped) {
                return Err(BlobError::PagesExhausted);
            }
        }
        mapped.own += bytes;
        Ok(Reserved {
            bytes,
            grant: self.clone(),
        })
    }
}

/// Room among the spans that no span has, until this is dropped.
pub struct Reserved {
    bytes: usize,
    grant: Grant,
}

impl Reserved {
    /// The bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Gives back all but `bytes`, if it has more.
    pub fn shrink(&mut self, bytes: usize) {
        let less = self.bytes.saturating_sub(bytes);
        self.bytes -= less;
        lock(&self.grant.0.pages.0.spans.mapped).own -= less;
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.shrink(0);
    }
}

/// Contiguous plaintext under a [`Grant`].
pub struct Span {
    body: Body,
    len: usize,
    grant: Grant,
}

impl Span {
    /// What it was taken under.
    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    /// The bytes, to fill.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        let len = self.len;
        &mut self.all_mut()[..len]
    }

    fn all_mut(&mut self) -> &mut [u8] {
        match &mut self.body {
            Body::Empty => &mut [],
            Body::Shared(run) => run.bytes_mut(),
            Body::Own(map) => map,
        }
    }
}

impl AsRef<[u8]> for Span {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        let all: &[u8] = match &self.body {
            Body::Empty => &[],
            Body::Shared(run) => run.bytes(),
            Body::Own(map) => map,
        };
        &all[..self.len]
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        wipe(self.all_mut());
        if let Body::Own(map) = std::mem::replace(&mut self.body, Body::Empty) {
            let bytes = map.len();
            // Unmapped first: what is counted is what is mapped, never less.
            drop(map);
            lock(&self.grant.0.pages.0.spans.mapped).own -= bytes;
        }
    }
}

impl Pages {
    /// Bytes mapped for spans.
    pub fn span_bytes(&self) -> usize {
        lock(&self.0.spans.mapped).bytes()
    }
}

#[cfg(test)]
#[path = "span_tests.rs"]
mod tests;
