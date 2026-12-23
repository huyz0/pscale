//! One space, as its group knows it.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use crate::group::{PageError, Source};
use crate::pager::Pager;
use crate::sys::{NotTaken, Region};

pub(crate) const HERE: u8 = 1;
pub(crate) const USED: u8 = 2;

/// For each page, whether it is there and was announced since the last look: what a reader asks
/// without a lock. Written under the group's lock, except for `USED`.
pub(crate) struct Flags(pub Box<[AtomicU8]>);

impl Flags {
    pub fn new(pages: usize) -> Self {
        Self((0..pages).map(|_| AtomicU8::new(0)).collect())
    }

    /// Whether `page` is there, which counts as a use of it.
    pub fn use_page(&self, page: usize) -> bool {
        let was = self.0[page].load(Ordering::Relaxed);
        // Of a page that went meanwhile the mark stays, and says of it once that it was used.
        if was == HERE {
            self.0[page].fetch_or(USED, Ordering::Relaxed);
        }
        was & HERE != 0
    }

    /// Uses those of `pages` that are there, up to the first that is not. Whether all are.
    pub fn use_pages(&self, pages: Range<usize>) -> bool {
        let end = pages.end.min(self.0.len());
        (pages.start..end).all(|page| self.use_page(page))
    }

    /// Whether all of `pages` are there. It uses none.
    pub fn here(&self, pages: Range<usize>) -> bool {
        let here = |page: &AtomicU8| page.load(Ordering::Relaxed) & HERE != 0;
        self.0[pages].iter().all(here)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Missing,
    /// Somebody waits for it, and there is no room to fetch it.
    Queued,
    /// Under way, and through which of the group's fetches.
    Fetching(u64),
    Here,
    Pinned,
    /// Zeros in place of what could not be read.
    Zero,
}

pub(crate) struct Failure {
    pub at: Instant,
    pub error: PageError,
}

/// A watch, as a member knows it.
pub(crate) struct Looking {
    pub began: Instant,
    /// The first failure since. It outlives the member.
    pub failed: Arc<OnceLock<PageError>>,
}

pub(crate) struct Member {
    pub region: Arc<Region>,
    pub source: Arc<dyn Source>,
    pub flags: Arc<Flags>,
    pub pages: Vec<Page>,
    /// The pages that a thread waits for, and until when.
    pub waits: BTreeMap<usize, Instant>,
    pub zeros: BTreeSet<usize>,
    pub failure: Option<Failure>,
    /// The watches that go on, the oldest first. A search begins and ends one: this needs no memory
    /// for it but the first time.
    watches: Vec<(u64, Looking)>,
    /// When the pager's thread looks at `waits` next, if it was told to.
    pub alarm: Option<Instant>,
}

impl Member {
    /// One that has `pages`, nobody waits for and nobody watches.
    pub fn new(
        region: Arc<Region>,
        source: Arc<dyn Source>,
        flags: Arc<Flags>,
        pages: Vec<Page>,
    ) -> Self {
        Member {
            region,
            source,
            flags,
            pages,
            waits: BTreeMap::new(),
            zeros: BTreeSet::new(),
            failure: None,
            watches: Vec::new(),
            alarm: None,
        }
    }

    /// Noted before any zeros are there, so that no search that sees them misses it.
    pub fn fail(&mut self, now: Instant, error: &PageError) {
        for (_, watch) in &self.watches {
            let _ = watch.failed.set(error.clone());
        }
        self.failure = Some(Failure {
            at: now,
            error: error.clone(),
        });
    }

    /// A watch begins, whose number is higher than those of all before.
    pub fn look(&mut self, watch: u64, looking: Looking) {
        self.watches.push((watch, looking));
    }

    /// `watch` ends, if it goes on here.
    pub fn look_away(&mut self, watch: u64) {
        if let Ok(at) = self.watches.binary_search_by_key(&watch, |(id, _)| *id) {
            self.watches.remove(at);
        }
    }

    /// When the newest watch began.
    pub fn newest(&self) -> Option<Instant> {
        self.watches.last().map(|(_, watch)| watch.began)
    }

    /// Answers who waits for `page`, which is missing, with zeros. The failure is noted.
    pub fn zero(&mut self, pager: &Pager, page: usize) {
        debug_assert!(self.failure.is_some());
        self.waits.remove(&page);
        match self.region.put_zeros(&pager.faults, page) {
            Ok(()) => {
                self.pages[page] = Page::Zero;
                self.zeros.insert(page);
            }
            // They fault again, and this is tried again.
            Err(_) => {
                self.pages[page] = Page::Missing;
                self.region.wake(&pager.faults, page);
            }
        }
    }

    /// Takes `page` away and has the source wipe it. A source that panics gets it wiped all the same:
    /// this may be the pager's thread.
    pub fn take(&self, page: usize) -> Result<(), NotTaken> {
        self.region.take(page, |bytes| wipe(&*self.source, bytes))
    }

    /// Takes the zeros out, and then the failure.
    pub fn recover(&mut self) -> Result<(), NotTaken> {
        while let Some(page) = self.zeros.pop_first() {
            let taken = self.region.take(page, |_| {});
            if taken.as_ref().err().is_none_or(|e| e.left) {
                self.pages[page] = Page::Missing;
            }
            taken?;
        }
        self.failure = None;
        Ok(())
    }
}

/// Has `source` wipe `bytes`, and does it for one that panics.
pub(crate) fn wipe(source: &dyn Source, bytes: &mut [u8]) {
    if catch_unwind(AssertUnwindSafe(|| source.wipe(bytes))).is_err() {
        bytes.fill(0);
        std::hint::black_box(&*bytes);
    }
}
