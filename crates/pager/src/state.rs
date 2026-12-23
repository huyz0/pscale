//! Which pages of a group's spaces are there, who waits for one, what goes when the budget is
//! full, and what failed.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use crate::group::{Fill, PageError, Settings, Source, Usage};
use crate::member::{Flags, HERE, Member, Page, USED};
use crate::pager::Pager;

pub(crate) struct State {
    pub members: BTreeMap<u64, Member>,
    /// The pages that may go, in the order in which they are looked at.
    pub clock: VecDeque<(u64, usize)>,
    /// The pages that are `Queued`, or were.
    pub queue: VecDeque<(u64, usize)>,
    /// The pages that are still there although the group was closed.
    pub leaving: Vec<(u64, usize)>,
    pub budget: usize,
    pub usage: Usage,
    pub closed: Option<PageError>,
    /// How many spaces are being dropped: no member any more, and not wiped yet.
    pub dropping: usize,
    pub next: u64,
}

/// What a group's handles, its spaces and its fills share.
pub(crate) struct Shared {
    pub pager: Arc<Pager>,
    pub settings: Settings,
    pub state: Mutex<State>,
    /// Told when `dropping` falls.
    pub dropped: Condvar,
}

/// How many pages are taken away before others get the lock, which the pager's thread may wait for: about a third of a millisecond.
pub(crate) const BATCH: usize = 16;

/// What to fetch once the lock is given up.
pub(crate) type Starts = Vec<(Arc<dyn Source>, Vec<Fill>)>;

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Makes the calls to the sources. A panic in one drops its fills, which fail.
    pub(crate) fn start(starts: Starts) {
        for (source, fills) in starts {
            // With the source: this may be its last handle.
            let _ = catch_unwind(AssertUnwindSafe(move || source.fetch(fills)));
        }
    }

    /// A thread waits for `page` of `id`. When to call [`Shared::expire`], if nothing else does by then.
    pub(crate) fn fault(self: &Arc<Self>, id: u64, page: usize, now: Instant) -> Option<Instant> {
        let mut state = self.lock();
        let member = state.members.get_mut(&id)?;
        match member.pages[page] {
            Page::Here | Page::Pinned | Page::Zero => {
                member.region.wake(&self.pager.faults, page);
                return None;
            }
            Page::Missing | Page::Queued | Page::Fetching(_) => {}
        }
        if member.failure.is_some() {
            member.zero(&self.pager, page);
            return None;
        }
        // Whose fault it is, is not known. By the oldest watch, one search that takes longer than the
        // limit would fail every other that misses a page.
        let began = member
            .watches
            .last_key_value()
            .map_or(now, |(_, watch)| watch.began);
        let until = *member
            .waits
            .entry(page)
            .or_insert(began + self.settings.limit);
        let alarm = member.alarm.is_none_or(|at| until < at).then_some(until);
        member.alarm = alarm.or(member.alarm);
        let mut starts = Starts::new();
        if member.pages[page] == Page::Missing {
            member.pages[page] = Page::Queued;
            state.queue.push_back((id, page));
            state.usage.faulted += 1;
            self.pump(&mut state, &mut starts);
        }
        drop(state);
        Self::start(starts);
        alarm
    }

    /// Fetches what is queued, as far as there is room.
    pub(crate) fn pump(self: &Arc<Self>, state: &mut State, starts: &mut Starts) {
        while let Some((id, page)) = state.queue.front().copied() {
            let queued = |m: &Member| m.pages[page] == Page::Queued;
            if state.members.get(&id).is_some_and(queued) {
                if !self.room(state) {
                    return;
                }
                self.fetch(state, id, page..page + 1, starts);
            }
            state.queue.pop_front();
        }
    }

    /// Marks `pages`, for which there is room, as under way.
    pub(crate) fn fetch(
        self: &Arc<Self>,
        state: &mut State,
        id: u64,
        pages: Range<usize>,
        starts: &mut Starts,
    ) {
        let member = state.members.get_mut(&id);
        let Some(member) = member.filter(|_| !pages.is_empty()) else {
            return;
        };
        state.usage.fetching += pages.len();
        state.usage.fetched += pages.len() as u64;
        // No two fetches have the same number, since each adds a page at least.
        let fetch = state.usage.fetched;
        member.pages[pages.clone()].fill(Page::Fetching(fetch));
        let fills = pages.map(|page| Fill {
            group: Some(Arc::clone(self)),
            id,
            page,
            fetch,
        });
        starts.push((Arc::clone(&member.source), fills.collect()));
    }

    /// Fetches those of `pages` that are missing, as far as there is room.
    pub fn announce(self: &Arc<Self>, id: u64, flags: &Flags, pages: Range<usize>) {
        let mut pages = pages.start..pages.end.min(flags.0.len());
        // Most often all are there, which takes no lock.
        let Some(first) = pages.find(|page| !flags.use_page(*page)) else {
            return;
        };
        let mut next = Some(first..pages.end);
        let mut asked = 0;
        while let Some(pages) = next {
            next = self.announce_some(id, flags, pages, &mut asked);
        }
    }

    /// Announces the first of `pages`, until as many others had to go for them as may in one turn.
    /// Returns those that are left. `asked` counts what the whole announcement fetches.
    fn announce_some(
        self: &Arc<Self>,
        id: u64,
        flags: &Flags,
        pages: Range<usize>,
        asked: &mut usize,
    ) -> Option<Range<usize>> {
        let mut starts = Starts::new();
        let mut state = self.lock();
        let mut run: Range<usize> = pages.start..pages.start;
        // What is announced may not push out what was announced with it, nor all that is there.
        let most = (state.budget - state.budget / 4).max(1);
        let evicted = state.usage.evicted;
        let mut left = None;
        for page in pages.clone() {
            let missing = |m: &Member| m.pages[page] == Page::Missing && m.failure.is_none();
            if !state.members.get(&id).is_some_and(missing) {
                flags.use_page(page);
                continue;
            }
            if state.usage.evicted - evicted >= BATCH as u64 {
                left = Some(page..pages.end);
                break;
            }
            // The run is not marked yet, so its room is counted here.
            state.usage.fetching += run.len();
            let fits = (*asked).max(state.usage.fetching) < most && self.room(&mut state);
            state.usage.fetching -= run.len();
            if !fits {
                break;
            }
            if run.end != page {
                self.fetch(&mut state, id, run, &mut starts);
                run = page..page;
            }
            run.end += 1;
            *asked += 1;
        }
        // Making room can have closed the group.
        if state.closed.is_none() {
            self.fetch(&mut state, id, run, &mut starts);
        }
        drop(state);
        Self::start(starts);
        left
    }

    /// Makes room for one page more, if any can go.
    pub(crate) fn room(&self, state: &mut State) -> bool {
        while state.usage.pages + state.usage.fetching >= state.budget {
            if state.closed.is_some() || !self.evict(state) {
                return false;
            }
        }
        state.closed.is_none()
    }

    /// Takes the page that was not used for longest, about.
    pub(crate) fn evict(&self, state: &mut State) -> bool {
        let once = state.clock.len();
        for passed in 0..=once {
            let Some((id, page)) = state.clock.pop_front() else {
                return false;
            };
            let Some(member) = state.members.get_mut(&id) else {
                continue;
            };
            let flags = &member.flags.0[page];
            // Each is passed over once at most, however often it is used meanwhile.
            if passed < once && flags.fetch_and(!USED, Ordering::Relaxed) & USED != 0 {
                state.clock.push_back((id, page));
                continue;
            }
            flags.store(0, Ordering::Relaxed);
            if let Err(e) = member.take(page) {
                if e.left {
                    member.pages[page] = Page::Missing;
                    state.usage.pages -= 1;
                }
                self.shut(state, &PageError::new(e.error));
                // Whoever finds this out may be the pager's thread, and has nobody to leave it to.
                self.sweep(state, usize::MAX);
                return false;
            }
            member.pages[page] = Page::Missing;
            state.usage.pages -= 1;
            state.usage.evicted += 1;
            return true;
        }
        false
    }

    /// Everybody's reads fail from here on. What is there has to be swept.
    pub(crate) fn shut(&self, state: &mut State, why: &PageError) {
        if state.closed.is_some() {
            return;
        }
        state.closed = Some(why.clone());
        state.clock.clear();
        state.queue.clear();
        let now = Instant::now();
        for (id, member) in &mut state.members {
            member.fail(now, why);
            for (page, is) in member.pages.iter().enumerate() {
                if matches!(is, Page::Here | Page::Pinned) {
                    member.flags.0[page].store(0, Ordering::Relaxed);
                    state.leaving.push((*id, page));
                }
            }
            for page in std::mem::take(&mut member.waits).into_keys() {
                member.zero(&self.pager, page);
            }
        }
    }

    /// Takes away `most` of the pages that are leaving. Whether that was all.
    pub(crate) fn sweep(&self, state: &mut State, most: usize) -> bool {
        for _ in 0..most {
            let Some((id, page)) = state.leaving.pop() else {
                return true;
            };
            let Some(member) = state.members.get_mut(&id) else {
                continue;
            };
            let count = match member.pages[page] {
                Page::Pinned => &mut state.usage.pinned,
                _ => &mut state.usage.pages,
            };
            *count -= 1;
            let stays = member.take(page).is_err_and(|e| !e.left);
            member.pages[page] = Page::Missing;
            if stays {
                member.region.blank(page);
                member.pages[page] = Page::Zero;
            }
        }
        state.leaving.is_empty()
    }

    /// The alarm of `id`: what is waited for there since too long will not come. When to call this
    /// again, if somebody still waits.
    pub(crate) fn expire(&self, id: u64, now: Instant) -> Option<Instant> {
        let mut state = self.lock();
        let member = state.members.get_mut(&id)?;
        if member.waits.values().any(|until| *until <= now) {
            let late = io::Error::new(io::ErrorKind::TimedOut, "a page did not come in time");
            member.fail(now, &PageError::new(late));
            for page in std::mem::take(&mut member.waits).into_keys() {
                member.zero(&self.pager, page);
            }
        }
        member.alarm = member.waits.values().min().copied();
        member.alarm
    }

    /// The end of one fetch.
    pub(crate) fn finish(self: &Arc<Self>, fill: &Fill, bytes: Result<&[u8], PageError>) {
        let (id, page) = (fill.id, fill.page);
        let mut starts = Starts::new();
        let mut state = self.lock();
        let s = &mut *state;
        s.usage.fetching -= 1;
        let open = s.closed.is_none();
        if let Some(member) = s.members.get_mut(&id).filter(|_| open)
            // Not if it was given up, though another fetch of the page may be under way.
            && member.pages[page] == Page::Fetching(fill.fetch)
        {
            let mut torn = None;
            let put = bytes.and_then(|bytes| {
                let put = member.region.put(&self.pager.faults, page, bytes);
                // A part of it may be there.
                put.map_err(|e| {
                    torn = member.take(page).err();
                    PageError::new(e)
                })
            });
            match put {
                Ok(()) => {
                    member.waits.remove(&page);
                    member.pages[page] = Page::Here;
                    member.flags.0[page].store(HERE, Ordering::Relaxed);
                    s.clock.push_back((id, page));
                    s.usage.pages += 1;
                }
                Err(error) => {
                    member.fail(Instant::now(), &error);
                    member.pages[page] = Page::Missing;
                    if member.waits.contains_key(&page) {
                        member.zero(&self.pager, page);
                    }
                    let queued = |p: &usize| member.pages[*p] == Page::Queued;
                    let given_up: Vec<usize> =
                        member.waits.keys().copied().filter(queued).collect();
                    for page in given_up {
                        member.zero(&self.pager, page);
                    }
                    if let Some(e) = torn {
                        member.zero(&self.pager, page);
                        if !e.left && member.pages[page] == Page::Zero {
                            member.region.blank(page);
                        }
                        self.shut(s, &PageError::new(e.error));
                        self.sweep(s, usize::MAX);
                    }
                }
            }
        }
        self.pump(s, &mut starts);
        drop(state);
        Self::start(starts);
    }
}
