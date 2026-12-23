//! The thread that hears of every fault of the process, and which space an address is in.

use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::thread::Builder;
use std::time::{Duration, Instant};

use crate::group::Group;
use crate::member::Flags;
use crate::state::Shared;
use crate::sys::{Faults, PAGE};

/// Where the faults of this process arrive. One thread hears them. It starts fetches and never
/// waits for one.
pub struct Pager {
    pub(crate) faults: Faults,
    spaces: RwLock<BTreeMap<usize, Entry>>,
}

/// One space, by where it begins.
#[derive(Clone)]
pub(crate) struct Entry {
    pub pages: usize,
    pub group: Weak<Shared>,
    pub id: u64,
    pub flags: Arc<Flags>,
}

/// The spaces in which somebody waits, or did, by when and by where they begin: at most two or three entries each.
type Alarms = BTreeMap<(Instant, usize), Weak<Shared>>;

/// Ends the process with the thread that has it.
struct Last;

impl Drop for Last {
    fn drop(&mut self) {
        std::process::abort();
    }
}

impl Pager {
    /// The process's pager, whose thread the first call starts. Refused where the kernel, or a
    /// container's rules, let a process hear of its faults not at all.
    pub fn get() -> io::Result<&'static Arc<Self>> {
        static PAGER: OnceLock<Result<Arc<Pager>, (io::ErrorKind, String)>> = OnceLock::new();
        let pager = PAGER.get_or_init(|| Self::start().map_err(|e| (e.kind(), e.to_string())));
        pager
            .as_ref()
            .map_err(|(kind, why)| io::Error::new(*kind, why.clone()))
    }

    fn start() -> io::Result<Arc<Self>> {
        let pager = Arc::new(Self {
            faults: Faults::open()?,
            spaces: RwLock::default(),
        });
        let heard = Arc::clone(&pager);
        let thread = Builder::new().name("pscale-pager".into());
        thread.spawn(move || heard.hear())?;
        Ok(pager)
    }

    fn hear(&self) {
        // Without this thread everybody who touches a missing page waits for ever.
        let _last = Last;
        let mut alarms = Alarms::new();
        loop {
            let now = Instant::now();
            while let Some(first) = alarms.first_entry().filter(|w| w.key().0 <= now) {
                let ((_, base), weak) = first.remove_entry();
                if let (Some(group), Some((entry, _))) = (weak.upgrade(), self.find(base))
                    && let Some(at) = group.expire(entry.id, now)
                {
                    alarms.insert((at, base), weak);
                }
            }
            // Rounded up, so that the wait is over when this returns.
            let millis = alarms.first_key_value().map_or(-1, |((until, _), _)| {
                let left = until.saturating_duration_since(now).as_millis() + 1;
                i32::try_from(left).unwrap_or(i32::MAX)
            });
            match self.faults.next(millis) {
                Ok(Some(at)) => {
                    let Some((entry, page)) = self.find(at) else {
                        // The space is gone, and so is whoever read it.
                        continue;
                    };
                    let Some(group) = entry.group.upgrade() else {
                        continue;
                    };
                    if let Some(until) = group.fault(entry.id, page, Instant::now()) {
                        let base = at - at % PAGE - page * PAGE;
                        alarms.insert((until, base), entry.group);
                    }
                }
                Ok(None) => {}
                // No error is known that passes, and none may end this thread: others wait for it.
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    /// The space that `at` is in, and which of its pages.
    pub(crate) fn find(&self, at: usize) -> Option<(Entry, usize)> {
        let spaces = self.spaces.read().unwrap_or_else(|e| e.into_inner());
        let (base, entry) = spaces.range(..=at).next_back()?;
        let page = (at - base) / PAGE;
        (page < entry.pages).then(|| (entry.clone(), page))
    }

    /// Announces `ranges` as far as spaces have them ([`Space::announce`](crate::Space::announce)), all at
    /// once: for a reader that knows its files by their slices only.
    pub fn announce(&self, ranges: &[&[u8]]) {
        let mut missing = Missing::new();
        {
            let spaces = self.spaces.read().unwrap_or_else(|e| e.into_inner());
            // Most often they are all of one space, and all there.
            let mut last = None;
            for bytes in ranges {
                let Some((space, pages)) = pages(&spaces, last, bytes) else {
                    continue;
                };
                last = Some(space);
                let (base, entry) = space;
                if !entry.flags.use_pages(pages.clone()) {
                    let of = missing.entry(base);
                    of.or_insert_with(|| (entry.clone(), vec![])).1.push(pages);
                }
            }
        }
        fetch(missing);
    }

    /// [`Self::announce`] for `ranges` (offset, length) of a `file` that lies in one space. Whether
    /// all of them were there.
    pub fn announce_in(&self, file: &[u8], ranges: &[(usize, usize)]) -> bool {
        let mut missing = Vec::new();
        let (base, entry) = {
            let spaces = self.spaces.read().unwrap_or_else(|e| e.into_inner());
            let Some(((base, entry), _)) = pages(&spaces, None, file) else {
                return false;
            };
            let from = file.as_ptr() as usize - base;
            for &(at, len) in ranges {
                let end = at.saturating_add(len).min(file.len());
                if at >= end {
                    continue;
                }
                let pages = (from + at) / PAGE..(from + end - 1) / PAGE + 1;
                if !entry.flags.use_pages(pages.clone()) {
                    missing.push(pages);
                }
            }
            if missing.is_empty() {
                return true;
            }
            (base, entry.clone())
        };
        fetch(Missing::from([(base, (entry, missing))]));
        false
    }

    /// Whether all of `bytes` are there, if a space has them.
    pub fn resident(&self, bytes: &[u8]) -> Option<bool> {
        let spaces = self.spaces.read().unwrap_or_else(|e| e.into_inner());
        let ((_, entry), pages) = pages(&spaces, None, bytes)?;
        Some(entry.flags.here(pages))
    }

    pub(crate) fn add(&self, base: usize, entry: Entry) {
        let mut spaces = self.spaces.write().unwrap_or_else(|e| e.into_inner());
        spaces.insert(base, entry);
    }

    pub(crate) fn remove(&self, base: usize) {
        let mut spaces = self.spaces.write().unwrap_or_else(|e| e.into_inner());
        spaces.remove(&base);
    }

    /// A group of spaces that hold at most `pages` pages together, and two at least.
    pub fn group(self: &Arc<Self>, pages: usize, settings: crate::Settings) -> Group {
        Group::new(Arc::clone(self), pages, settings)
    }
}

type Placed<'a> = (usize, &'a Entry);

/// Pages to fetch, some of them missing, of the space at each address.
type Missing = BTreeMap<usize, (Entry, Vec<Range<usize>>)>;

/// Fetches what is missing of these, neighbours together. None pushes out another.
fn fetch(missing: Missing) {
    let mut asked = BTreeMap::new();
    for (entry, mut ranges) in missing.into_values() {
        let Some(group) = entry.group.upgrade() else {
            continue;
        };
        ranges.sort_unstable_by_key(|pages| pages.start);
        let asked = asked.entry(entry.group.as_ptr()).or_insert(0);
        let mut ranges = ranges.into_iter().peekable();
        while let Some(mut pages) = ranges.next() {
            while let Some(next) = ranges.next_if(|next| next.start <= pages.end) {
                pages.end = pages.end.max(next.end);
            }
            group.announce(entry.id, &entry.flags, pages, asked);
        }
    }
}

/// The space that has `bytes`, which may be `last`, and their pages.
#[inline]
fn pages<'a>(
    spaces: &'a BTreeMap<usize, Entry>,
    last: Option<Placed<'a>>,
    bytes: &[u8],
) -> Option<(Placed<'a>, Range<usize>)> {
    let at = bytes.as_ptr() as usize;
    let end = at + bytes.len().checked_sub(1)?;
    let has = |(base, entry): &Placed<'_>| at >= *base && (at - base) / PAGE < entry.pages;
    let space = last.filter(has).or_else(|| {
        let (base, entry) = spaces.range(..=at).next_back()?;
        Some((*base, entry)).filter(has)
    })?;
    let base = space.0;
    Some((space, (at - base) / PAGE..(end - base) / PAGE + 1))
}
