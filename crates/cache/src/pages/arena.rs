//! The page arena: one anonymous mapping, locked in RAM and left out of core dumps, handed out
//! as runs of whole 4 KiB pages. Runs never overlap, so each is a slice only its owner touches.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use memmap2::{Advice, MmapMut};

/// Locks a mapping in RAM (`MmapMut::lock`, or a test's stand-in).
pub type Locker = dyn Fn(&MmapMut) -> io::Result<()>;

/// The page size runs are counted in.
pub const PAGE: usize = 4096;

/// Asks for the mapping in huge pages where the kernel has them: a read of a block that is not in
/// the CPU's caches otherwise waits for its address to be looked up too. All of the mapping is to be
/// in RAM as it is, so they cost no memory. Asked before it is locked, which is when it is filled.
fn huge_pages(map: &MmapMut) {
    // A kernel built without them refuses: the pages are small ones then.
    let _ = map.advise(Advice::HugePage);
}

/// Free runs, indexed both by start (to coalesce) and by length (to find the best fit).
#[derive(Default)]
struct Free {
    by_start: BTreeMap<u32, u32>,
    by_len: BTreeSet<(u32, u32)>,
    used: u32,
}

impl Free {
    fn put(&mut self, start: u32, len: u32) {
        self.by_start.insert(start, len);
        self.by_len.insert((len, start));
    }

    fn take(&mut self, start: u32, len: u32) {
        self.by_start.remove(&start);
        self.by_len.remove(&(len, start));
    }
}

/// One locked mapping, carved into runs.
pub struct Arena {
    /// Held so the mapping lives as long as the arena; read only through `base`.
    _map: Option<MmapMut>,
    base: NonNull<u8>,
    pages: u32,
    locked: bool,
    free: Mutex<Free>,
}

// SAFETY: `base` points into `_map`, which lives as long as the arena and never moves. The
// arena itself never reads or writes through `base`; only `Run`s do, and `alloc` hands out
// disjoint page ranges, each to one `Run`, so no two threads reach the same byte through it.
#[allow(unsafe_code)]
unsafe impl Send for Arena {}

// SAFETY: as for `Send`: shared access to the arena is the `free` mutex alone.
#[allow(unsafe_code)]
unsafe impl Sync for Arena {}

impl Arena {
    /// A mapping of `bytes` rounded up to whole pages, locked by `lock` if given (`mlock`, which
    /// fails when the process may not lock that much: `RLIMIT_MEMLOCK`); the mapping is then
    /// dropped.
    pub fn new(bytes: usize, lock: Option<&Locker>) -> io::Result<Self> {
        let pages = u32::try_from(bytes.div_ceil(PAGE))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "arena over 16 TiB"))?;
        if pages == 0 {
            return Ok(Self {
                _map: None,
                base: NonNull::dangling(),
                pages: 0,
                locked: lock.is_some(),
                free: Mutex::new(Free::default()),
            });
        }
        let mut map = MmapMut::map_anon(pages as usize * PAGE)?;
        huge_pages(&map);
        if let Some(lock) = lock {
            lock(&map)?;
        }
        dont_dump(&map)?;
        let base = NonNull::new(map.as_mut_ptr()).expect("a mapping is never at address 0");
        let mut free = Free::default();
        free.put(0, pages);
        Ok(Self {
            _map: Some(map),
            base,
            pages,
            locked: lock.is_some(),
            free: Mutex::new(free),
        })
    }

    /// Whether the mapping was locked in RAM (the lock call succeeded).
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// The mapping's size.
    pub fn bytes(&self) -> usize {
        self.pages as usize * PAGE
    }

    /// Pages handed out now.
    pub fn used(&self) -> u32 {
        lock(&self.free).used
    }

    /// A run of `pages` pages (at least one), the smallest free run that fits, or `None` when
    /// none does. Its bytes are zero.
    pub fn alloc(self: &Arc<Self>, pages: u32) -> Option<Run> {
        debug_assert!(pages > 0);
        let mut free = lock(&self.free);
        let &(len, start) = free.by_len.range((pages, 0)..).next()?;
        free.take(start, len);
        if len > pages {
            free.put(start + pages, len - pages);
        }
        free.used += pages;
        Some(Run {
            arena: Arc::clone(self),
            start,
            pages,
        })
    }

    fn release(&self, start: u32, pages: u32) {
        let mut free = lock(&self.free);
        free.used -= pages;
        let (mut start, mut len) = (start, pages);
        if let Some((&prev, &plen)) = free.by_start.range(..start).next_back()
            && prev + plen == start
        {
            free.take(prev, plen);
            start = prev;
            len += plen;
        }
        if let Some(&nlen) = free.by_start.get(&(start + len)) {
            free.take(start + len, nlen);
            len += nlen;
        }
        free.put(start, len);
    }

    /// Where the mapping starts, for tests that find it in `/proc/self/smaps`.
    #[cfg(test)]
    pub fn base(&self) -> usize {
        self.base.as_ptr() as usize
    }

    /// Free runs, for tests: (start, pages) in order.
    #[cfg(test)]
    pub fn free_runs(&self) -> Vec<(u32, u32)> {
        lock(&self.free)
            .by_start
            .iter()
            .map(|(s, l)| (*s, *l))
            .collect()
    }
}

#[cfg(target_os = "linux")]
fn dont_dump(map: &MmapMut) -> io::Result<()> {
    map.advise(Advice::DontDump)
}

#[cfg(not(target_os = "linux"))]
fn dont_dump(_map: &MmapMut) -> io::Result<()> {
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whole pages of the arena, owned by one holder until dropped, when they go back to the free
/// list. The owner zeroes them first; `Run` itself only frees.
pub struct Run {
    arena: Arc<Arena>,
    start: u32,
    pages: u32,
}

impl Run {
    fn ptr(&self) -> *mut u8 {
        self.arena
            .base
            .as_ptr()
            .wrapping_add(self.start as usize * PAGE)
    }

    fn len(&self) -> usize {
        self.pages as usize * PAGE
    }

    /// The run's bytes.
    pub fn bytes(&self) -> &[u8] {
        debug_assert!(self.start + self.pages <= self.arena.pages);
        // SAFETY: `start..start + pages` lies inside the mapping (`alloc` took it from the free
        // list, which only holds pages of the mapping), the mapping lives while `self.arena`
        // does, and no other run covers these pages, so nothing writes them while this borrow
        // of `self` lasts.
        #[allow(unsafe_code)]
        unsafe {
            std::slice::from_raw_parts(self.ptr(), self.len())
        }
    }

    /// The run's bytes, to fill.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        debug_assert!(self.start + self.pages <= self.arena.pages);
        // SAFETY: as in `bytes`, and `&mut self` makes this the only borrow of the run.
        #[allow(unsafe_code)]
        unsafe {
            std::slice::from_raw_parts_mut(self.ptr(), self.len())
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.arena.release(self.start, self.pages);
    }
}
