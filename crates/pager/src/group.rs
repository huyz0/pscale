//! The spaces of one database, as those who read them and those who fill them see them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::error::Error;
use std::fmt;
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::member::{Flags, HERE, Looking, Member, Page, wipe};
use crate::pager::{Entry, Pager};
use crate::state::{BATCH, Shared, Starts, State};
use crate::sys::{PAGE, Region};

/// Where a space's pages come from.
pub trait Source: Send + Sync {
    /// Starts to fetch `pages`, which follow each other, and returns without waiting for them:
    /// everybody's faults wait meanwhile. Each is answered through its [`Fill`]; one that is dropped, also by a panic, failed.
    fn fetch(&self, pages: Vec<Fill>);

    /// Zeroes a page that is about to be given back.
    fn wipe(&self, page: &mut [u8]);
}

/// Why a page was not read.
#[derive(Clone, Debug)]
pub struct PageError(Arc<dyn Error + Send + Sync>);

impl PageError {
    /// The error that a source had.
    pub fn new(why: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(Arc::from(why.into()))
    }

    /// What the source said.
    pub fn get(&self) -> &(dyn Error + Send + Sync + 'static) {
        &*self.0
    }
}

impl fmt::Display for PageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Error for PageError {}

/// How a group waits.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// How long a [`Watch`] may go on waiting for pages, all of them together.
    pub limit: Duration,
    /// How long after a failure a space refuses to be read, before it is tried again.
    pub retry: Duration,
    /// Whether pages are locked in RAM. The kernel counts all of a space, also what is not there,
    /// towards what the process may lock (`RLIMIT_MEMLOCK`), and refuses a space past that.
    pub locked: bool,
}

/// What a group holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Pages that are there and may go.
    pub pages: usize,
    /// Pages under way.
    pub fetching: usize,
    /// Pages that stay.
    pub pinned: usize,
    /// Pages that faults asked for, rather than announcements, since the group began.
    pub faulted: u64,
    /// Pages asked for since the group began.
    pub fetched: u64,
    /// Pages taken away for others since the group began.
    pub evicted: u64,
}

/// A page that a source was asked for.
pub struct Fill {
    pub(crate) group: Option<Arc<Shared>>,
    pub(crate) id: u64,
    pub(crate) page: usize,
    pub(crate) fetch: u64,
}

impl Fill {
    /// Which page of its space.
    pub fn page(&self) -> usize {
        self.page
    }

    /// Here it is: [`PAGE`] bytes, the last page of a file filled up. They are copied, unless
    /// nobody may read them any more.
    pub fn put(mut self, bytes: &[u8]) {
        assert_eq!(bytes.len(), PAGE);
        if let Some(group) = self.group.take() {
            group.finish(&self, Ok(bytes));
        }
    }

    /// It cannot be read.
    pub fn fail(mut self, why: PageError) {
        if let Some(group) = self.group.take() {
            group.finish(&self, Err(why));
        }
    }
}

impl Drop for Fill {
    fn drop(&mut self) {
        if let Some(group) = self.group.take() {
            let why = PageError::new("the read of a page was given up");
            group.finish(self, Err(why));
        }
    }
}

const DAY: Duration = Duration::from_secs(86_400);

/// The least budget. One load may touch two pages, and with room for one each would push out the other
/// for ever.
const LEAST: usize = 2;

/// The spaces of one database, and what they may hold together.
#[derive(Clone)]
pub struct Group(pub(crate) Arc<Shared>);

impl Group {
    pub(crate) fn new(pager: Arc<Pager>, budget: usize, mut settings: Settings) -> Self {
        // So that adding it to the time of day cannot fail.
        settings.limit = settings.limit.min(DAY);
        Self(Arc::new(Shared {
            pager,
            settings,
            state: Mutex::new(State {
                members: BTreeMap::new(),
                clock: VecDeque::new(),
                queue: VecDeque::new(),
                leaving: Vec::new(),
                budget: budget.max(LEAST),
                usage: Usage::default(),
                closed: None,
                dropping: 0,
                next: 0,
            }),
            dropped: Condvar::new(),
        }))
    }

    /// Address space for `pages` pages that `source` has. The pages in `pinned` are put there now and
    /// stay as long as the space, outside of the budget: whoever reads only them never waits.
    pub fn space<'a>(
        &self,
        source: Arc<dyn Source>,
        pages: usize,
        pinned: impl IntoIterator<Item = (usize, &'a [u8])>,
    ) -> Result<Space, PageError> {
        let pinned: Vec<(usize, &[u8])> = pinned.into_iter().collect();
        if pinned.iter().any(|(at, b)| *at >= pages || b.len() != PAGE) {
            return Err(PageError::new("a pinned page that is none of the space's"));
        }
        let faults = &self.0.pager.faults;
        let region = Region::new(faults, pages, self.0.settings.locked);
        let mut region = region.map_err(PageError::new)?;
        let flags = Arc::new(Flags::new(pages));
        // Nobody knows of the region yet, so this needs no lock.
        let mut are = vec![Page::Missing; pages];
        let mut put = Ok(());
        for (page, bytes) in pinned {
            if put.is_ok() && are[page] == Page::Missing {
                put = region.put(faults, page, bytes);
                if put.is_ok() {
                    are[page] = Page::Pinned;
                    flags.0[page].store(HERE, Ordering::Relaxed);
                } else {
                    // If this fails too, what was put of it goes with the region.
                    let _ = region.take(page, |bytes| wipe(&*source, bytes));
                }
            }
        }
        let there: Vec<usize> = (0..pages).filter(|i| are[*i] == Page::Pinned).collect();
        let mut state = self.0.lock();
        let closed = state.closed.clone().map_or(Ok(()), Err);
        if let Err(why) = put.map_err(PageError::new).and(closed) {
            drop(state);
            region.wipe(there.into_iter(), |bytes| wipe(&*source, bytes));
            return Err(why);
        }
        let region = Arc::new(region);
        let id = state.next;
        state.next += 1;
        state.usage.pinned += there.len();
        let member = Member {
            region: Arc::clone(&region),
            source: Arc::clone(&source),
            flags: Arc::clone(&flags),
            pages: are,
            waits: BTreeMap::new(),
            zeros: BTreeSet::new(),
            failure: None,
            watches: BTreeMap::new(),
            alarm: None,
        };
        state.members.insert(id, member);
        drop(state);
        let entry = Entry {
            pages,
            group: Arc::downgrade(&self.0),
            id,
            flags: Arc::clone(&flags),
        };
        self.0.pager.add(region.base(), entry);
        Ok(Space {
            group: self.clone(),
            id,
            region,
            flags,
            source,
        })
    }

    /// Begins a search over `spaces`, all of this group. Refused, with the error, if a page of
    /// one could not be read a moment ago.
    pub fn watch<'a>(
        &self,
        spaces: impl IntoIterator<Item = &'a Space>,
    ) -> Result<Watch, PageError> {
        let now = Instant::now();
        let ours = |space: &&Space| Arc::ptr_eq(&space.group.0, &self.0);
        let spaces: Vec<&Space> = spaces.into_iter().inspect(|s| assert!(ours(s))).collect();
        let mut state = self.0.lock();
        let s = &mut *state;
        if let Some(why) = &s.closed {
            return Err(why.clone());
        }
        let watch = s.next;
        s.next += 1;
        let mut watching = Watch {
            group: self.clone(),
            watch,
            spaces: Vec::new(),
            failed: Arc::default(),
        };
        let mut refused = None;
        for space in spaces {
            let Some(member) = s.members.get_mut(&space.id) else {
                continue;
            };
            if let Some(failure) = &member.failure {
                if now.saturating_duration_since(failure.at) < self.0.settings.retry {
                    refused = Some(failure.error.clone());
                    break;
                }
                if let Err(e) = member.recover() {
                    let why = PageError::new(e.error);
                    self.0.shut(s, &why);
                    self.0.sweep(s, usize::MAX);
                    refused = Some(why);
                    break;
                }
            }
            let looking = Looking {
                began: now,
                failed: Arc::clone(&watching.failed),
            };
            member.watches.insert(watch, looking);
            watching.spaces.push(space.id);
        }
        // First the lock, which the end of a watch takes.
        drop(state);
        match refused {
            Some(why) => Err(why),
            None => Ok(watching),
        }
    }

    /// Changes how many pages the group may hold; those that are too many go now.
    pub fn set_budget(&self, pages: usize) {
        let mut starts = Starts::new();
        self.0.lock().budget = pages.max(LEAST);
        let mut more = true;
        while more {
            let mut state = self.0.lock();
            more = (0..BATCH).all(|_| {
                let held = state.usage.pages + state.usage.fetching;
                held > state.budget && self.0.evict(&mut state)
            });
            self.0.pump(&mut state, &mut starts);
        }
        Shared::start(starts);
    }

    /// Takes away every page, for good, before it returns. What reads the spaces from now on, or is reading them,
    /// fails with `why`; no page that is under way is put there.
    pub fn close(&self, why: PageError) {
        self.0.shut(&mut self.0.lock(), &why);
        while !self.0.sweep(&mut self.0.lock(), BATCH) {}
        // Others may be dropping spaces, which are none of the group's by now.
        let state = self.0.lock();
        let dropped = &self.0.dropped;
        let state = dropped.wait_while(state, |state| state.dropping > 0);
        drop(state.unwrap_or_else(PoisonError::into_inner));
    }

    /// Fails once the group was closed, or closed itself because the kernel failed it. Then pinned pages
    /// are zeros too, so whoever reads those without a [`Watch`] asks this afterwards.
    pub fn check(&self) -> Result<(), PageError> {
        self.0.lock().closed.clone().map_or(Ok(()), Err)
    }

    /// What it holds now.
    pub fn usage(&self) -> Usage {
        self.0.lock().usage
    }
}

/// Address space whose pages come when they are read.
pub struct Space {
    group: Group,
    id: u64,
    region: Arc<Region>,
    flags: Arc<Flags>,
    source: Arc<dyn Source>,
}

impl Space {
    /// All of it. Reading a page that is missing waits for it, so this is for a thread that may wait.
    ///
    /// # Safety
    ///
    /// Bytes that could not be read, or not again, are zeros. So a value read twice may differ, and no code
    /// may rely on having checked it: an index has to be checked where it is used, on a copy. What was found
    /// is worth nothing unless [`Watch::check`] says so afterwards, for a watch that began before.
    #[allow(unsafe_code)]
    pub unsafe fn bytes(&self) -> &[u8] {
        self.region.bytes()
    }

    /// As [`Group::check`], of its group.
    pub fn check(&self) -> Result<(), PageError> {
        self.group.check()
    }

    /// Fetches those of `pages` that are missing, together, as far as there is room. Returns at once.
    pub fn announce(&self, pages: Range<usize>) {
        self.group.0.announce(self.id, &self.flags, pages);
    }

    /// Whether all of `pages` are there.
    pub fn resident(&self, pages: Range<usize>) -> bool {
        self.flags.here(pages)
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        self.group.0.pager.remove(self.region.base());
        // Only its list of pages is kept: its handle of the region has to go first.
        let mut state = self.group.0.lock();
        let member = state.members.remove(&self.id);
        state.dropping += 1;
        drop(state);
        let pages = member.map(|m| m.pages).unwrap_or_default();
        let there = |i: &usize| matches!(pages[*i], Page::Here | Page::Pinned);
        // The group's was the only other one, and went with the member. Without the lock, since this may take a while.
        let region = Arc::get_mut(&mut self.region);
        debug_assert!(region.is_some());
        if let Some(region) = region {
            region.wipe((0..pages.len()).filter(there), |b| wipe(&*self.source, b));
            // Before its room is given to others.
            region.unmap();
        }
        let mut starts = Starts::new();
        let mut state = self.group.0.lock();
        state.dropping -= 1;
        self.group.0.dropped.notify_all();
        let count = |what: Page| pages.iter().filter(|p| **p == what).count();
        state.usage.pages -= count(Page::Here);
        state.usage.pinned -= count(Page::Pinned);
        let others = |(id, _): &(u64, usize)| *id != self.id;
        state.clock.retain(others);
        state.queue.retain(others);
        state.leaving.retain(others);
        self.group.0.pump(&mut state, &mut starts);
        drop(state);
        Shared::start(starts);
    }
}

/// One search over some spaces: from before it reads until nothing of what it read is needed.
pub struct Watch {
    group: Group,
    watch: u64,
    spaces: Vec<u64>,
    failed: Arc<OnceLock<PageError>>,
}

impl Watch {
    /// Whether all that was read since the watch began was there. If not, what was found is worth
    /// nothing, and the error is why.
    pub fn check(&self) -> Result<(), PageError> {
        if let Some(why) = self.failed.get() {
            return Err(why.clone());
        }
        // Also if its spaces are gone since.
        self.group.check()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut state = self.group.0.lock();
        for id in &self.spaces {
            if let Some(member) = state.members.get_mut(id) {
                member.watches.remove(&self.watch);
            }
        }
    }
}
