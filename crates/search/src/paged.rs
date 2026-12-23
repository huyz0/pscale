//! [`Pages`]: what one database's searches have in memory of the files that they read a page at a
//! time.
//!
//! A page is one block of a pack. Whoever reads one that is missing waits for it, so searches
//! belong on threads that may wait, and never on one that [`Tasks`] needs.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use lucene_store::{ExternalPager, register_external_pager};
use pscale_blob::{BlobError, Priority};
use pscale_cache::{Cache, CacheClass, CachedObject, wipe};
use pscale_pager::{Fill, Group, PAGE, PageError, Pager, Settings, Source, Usage, Watch};
use pscale_sst::crypt::crc_ok;

use crate::directory::PackDirectory;
use crate::memory::{Held, Kept, Locked, Room};
use crate::open::read_error;
use crate::pack::{BLOCK, Block, Contents, OVERHEAD, Opener, Placed, Region};
use crate::{Error, Result};

const _: () = assert!(PAGE == BLOCK);

/// Runs what fetches pages: the node's runtime.
pub trait Tasks: Send + Sync {
    /// Starts `task`, and returns without waiting for any of it.
    fn run(&self, task: BoxFuture<'static, ()>);
}

/// What a database's searches may take.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Bytes of pages in memory, beside the heads.
    pub bytes: usize,
    /// How long one search may wait for pages in all.
    pub wait: Duration,
    /// How long after a failed read searches of that segment fail at once.
    pub retry: Duration,
}

/// The pages whose blocks are fetched at once, at most. Their bytes are on the heap, still sealed.
const UNDER_WAY: usize = 256;
/// The most pages of one GET: a megabyte takes the store little longer than one block does.
const READ_PAGES: usize = 16;
/// How many blocks are decrypted at once, each in locked memory of its own.
const SCRATCHES: usize = 4;
/// How far ahead of a search a posting list is fetched.
const LIST_AHEAD: usize = 1 << 20;

/// See the module documentation. Clones share everything.
#[derive(Clone)]
pub struct Pages(Arc<Shared>);

struct Shared {
    room: Room,
    /// The pages that it was made for.
    most: usize,
    group: Group,
    tasks: Arc<dyn Tasks>,
    scratches: [Mutex<Kept>; SCRATCHES],
    reads: Mutex<Reads>,
    _pages: Locked,
    /// Of what is under way, still sealed.
    _under_way: Held,
}

/// Reads that wait, and the pages of those that do not.
#[derive(Default)]
struct Reads {
    waiting: VecDeque<Read>,
    under_way: usize,
    /// Whether somebody is in [`Shared::start`], who sees what the others would.
    starting: bool,
}

/// Some pages that follow one another.
struct Read {
    of: Blocks,
    pages: Vec<(Block, Fill)>,
}

/// One segment's pages, in its pack.
#[derive(Clone)]
struct Blocks {
    shared: Arc<Shared>,
    object: CachedObject,
    opener: Arc<Opener>,
    region: Region,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets lucene-rust say what it is about to read.
struct Lucene(Arc<Pager>);

impl ExternalPager for Lucene {
    fn resident(&self, bytes: &[u8]) -> Option<bool> {
        self.0.resident(bytes)
    }

    fn announce(&self, ranges: &[&[u8]]) {
        self.0.announce(ranges);
    }

    fn announce_in(&self, file: &[u8], ranges: &[(usize, usize)]) -> bool {
        self.0.announce_in(file, ranges)
    }

    fn list_ahead(&self) -> usize {
        LIST_AHEAD
    }
}

impl Pages {
    /// For the searches of `room`'s database, within its memory, all of which is held from now on. None
    /// where the kernel, or a container's rules, let no process fetch its own pages: then segments
    /// have to be read whole.
    pub fn new(
        cache: &Cache,
        room: &Room,
        tasks: Arc<dyn Tasks>,
        limits: Limits,
    ) -> Result<Option<Self>> {
        let Ok(pager) = Pager::get() else {
            return Ok(None);
        };
        // One for the process: false says that there is one.
        register_external_pager(Box::new(Lucene(Arc::clone(pager))));
        let failed = |e| read_error(room.db(), e);
        // What a group holds at the least.
        let pages = (limits.bytes / PAGE).max(2);
        let locked = room.hold_locked(pages.saturating_mul(PAGE));
        let locked = locked.map_err(failed)?;
        let under_way = room.memory().hold(pages.min(UNDER_WAY) * PAGE);
        let scratch = || room.span(BLOCK + OVERHEAD).map(Mutex::new).map_err(failed);
        let settings = Settings {
            limit: limits.wait,
            retry: limits.retry,
            locked: cache.must_lock(),
        };
        Ok(Some(Pages(Arc::new(Shared {
            room: room.clone(),
            most: pages,
            group: pager.group(pages, settings),
            tasks,
            scratches: [scratch()?, scratch()?, scratch()?, scratch()?],
            reads: Mutex::default(),
            _pages: locked,
            _under_way: under_way.map_err(failed)?,
        }))))
    }

    pub(crate) fn room(&self) -> &Room {
        &self.0.room
    }

    /// Begins a search over `segments`, opened with these pages: what it finds is worth
    /// something only if [`Watch::check`] says so after its last read. Fails if one of
    /// them could not be read a moment ago.
    pub fn watch<'a>(
        &self,
        segments: impl IntoIterator<Item = &'a PackDirectory>,
    ) -> std::result::Result<Watch, PageError> {
        let spaces = segments.into_iter().filter_map(PackDirectory::space);
        self.0.group.watch(spaces)
    }

    /// Takes every page away, for good: the database was revoked, or is closed. Searches that are
    /// under way fail.
    pub fn close(&self) {
        let revoked = Error::Revoked(self.0.room.db());
        self.0.group.close(PageError::new(revoked));
    }

    /// Holds no more than `bytes` of pages from now on, of the most that it was made with.
    pub fn shrink(&self, bytes: usize) {
        self.0.group.set_budget(self.0.most.min(bytes / PAGE));
    }

    /// Fails once the database was revoked or these are closed, which they also do themselves if the kernel fails them. From then
    /// on heads read as zeros too: what a commit, a seal or an open made of one is worth
    /// something only if this says so after its last read.
    pub fn check(&self) -> std::result::Result<(), PageError> {
        let room = &self.0.room;
        let granted = room.check().map_err(|e| read_error(room.db(), e));
        granted.map_err(PageError::new)?;
        self.0.group.check()
    }

    /// What it holds, in pages.
    pub fn usage(&self) -> Usage {
        self.0.group.usage()
    }

    /// The segment at `at`, whose head is in `head` and holds `contents`. After the head, `head` has
    /// a block of zeros. `held` is as much memory as `head` has.
    pub(crate) fn directory(
        &self,
        cache: &Cache,
        opener: Opener,
        at: &Placed,
        head: &[u8],
        contents: Contents,
        mut held: Locked,
    ) -> Result<PackDirectory> {
        let whole = contents.whole.div_ceil(PAGE);
        // The last page of a segment may be a short one: what follows it is read by nobody.
        let page = |at: usize| &head[at..at + PAGE];
        let copies = contents.copies.iter().map(|(n, r)| (*n, page(r.start)));
        let pinned = (0..whole).map(|n| (n, page(n * PAGE))).chain(copies);
        // No more than it is: of the head's last page, and that of its whole files, one may be short.
        let bytes = (whole + contents.copies.len()) * PAGE;
        let room = &self.0.room;
        held.shrink(bytes);
        let object = cache.object(at.pack.key(), None, CacheClass::Data);
        let object = object.with_priority(Priority::Foreground);
        let source = Arc::new(Blocks {
            shared: Arc::clone(&self.0),
            object: object.with_verifier(Arc::new(crc_ok)),
            opener: Arc::new(opener),
            region: at.region,
        });
        let space = self.0.group.space(source, at.region.blocks().len(), pinned);
        let space = space.map_err(|e| Error::Read(Box::new(e)))?;
        Ok(PackDirectory::paged(
            room.clone(),
            space,
            held,
            contents.files,
        ))
    }
}

impl Shared {
    /// Starts reads as long as there is room for them.
    fn start(self: &Arc<Self>) {
        let mut reads = lock(&self.reads);
        if std::mem::replace(&mut reads.starting, true) {
            return;
        }
        let fits = |reads: &mut Reads| {
            let pages = reads.waiting.front()?.pages.len();
            let fits = reads.under_way + pages <= UNDER_WAY;
            fits.then(|| reads.waiting.pop_front()).flatten()
        };
        while let Some(read) = fits(&mut reads) {
            let pages = read.pages.len();
            reads.under_way += pages;
            drop(reads);
            let task = read.run(Ends(Arc::clone(self), pages));
            // One that is dropped, here too, fails its pages and has ended.
            let _ = catch_unwind(AssertUnwindSafe(|| self.tasks.run(Box::pin(task))));
            reads = lock(&self.reads);
        }
        reads.starting = false;
    }

    /// Decrypts what was read of `block`, and puts it where it belongs.
    fn put(
        &self,
        opener: &Opener,
        block: &Block,
        raw: std::result::Result<Bytes, BlobError>,
        page: Fill,
    ) {
        let failed = |e| PageError::new(read_error(self.room.db(), e));
        let raw = match self.room.check().and(raw) {
            Ok(raw) => raw,
            Err(e) => return page.fail(failed(e)),
        };
        let free = self.scratches.iter().find_map(|s| s.try_lock().ok());
        let mut scratch = free.unwrap_or_else(|| lock(&self.scratches[page.page() % SCRATCHES]));
        let buf = scratch.span.bytes_mut();
        let sealed = &mut buf[..raw.len()];
        sealed.copy_from_slice(&raw);
        match opener.open_in_place(block, sealed).map(<[u8]>::len) {
            Ok(len) => {
                buf[len..].fill(0);
                page.put(&buf[..PAGE]);
            }
            Err(e) => page.fail(PageError::new(e)),
        }
        wipe(buf);
    }
}

/// A read that ends, however it does: others have its room.
struct Ends(Arc<Shared>, usize);

impl Drop for Ends {
    fn drop(&mut self) {
        lock(&self.0.reads).under_way -= self.1;
        self.0.start();
    }
}

impl Read {
    async fn run(self, _ends: Ends) {
        let Blocks {
            shared,
            object,
            opener,
            ..
        } = &self.of;
        if let Err(e) = shared.room.check() {
            let why = PageError::new(read_error(shared.room.db(), e));
            let pages = self.pages.into_iter();
            return pages.for_each(|(_, page)| page.fail(why.clone()));
        }
        let ranges: Vec<_> = self.pages.iter().map(|(b, _)| (b.offset, b.len)).collect();
        let raw = object.read_blocks_past_ram(&ranges).await;
        for ((block, page), raw) in self.pages.into_iter().zip(raw) {
            shared.put(opener, &block, raw, page);
        }
    }
}

impl Source for Blocks {
    fn fetch(&self, pages: Vec<Fill>) {
        let mut pages = pages.into_iter().map(|p| (self.region.block(p.page()), p));
        let mut reads = lock(&self.shared.reads);
        loop {
            let pages: Vec<_> = pages.by_ref().take(READ_PAGES).collect();
            if pages.is_empty() {
                break;
            }
            let of = self.clone();
            reads.waiting.push_back(Read { of, pages });
        }
        drop(reads);
        self.shared.start();
    }

    fn wipe(&self, page: &mut [u8]) {
        wipe(page);
    }
}
