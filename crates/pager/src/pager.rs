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

    /// Announces `bytes`, if a space has them ([`Space::announce`](crate::Space::announce)): for a
    /// reader that knows its files by their slices only.
    pub fn announce(&self, bytes: &[u8]) {
        if let Some((entry, pages)) = self.pages(bytes)
            && let Some(group) = entry.group.upgrade()
        {
            group.announce(entry.id, &entry.flags, pages);
        }
    }

    /// Whether all of `bytes` are there, if a space has them.
    pub fn resident(&self, bytes: &[u8]) -> Option<bool> {
        let (entry, pages) = self.pages(bytes)?;
        Some(entry.flags.here(pages))
    }

    fn pages(&self, bytes: &[u8]) -> Option<(Entry, Range<usize>)> {
        let at = bytes.as_ptr() as usize;
        let last = at + bytes.len().checked_sub(1)?;
        let (entry, first) = self.find(at)?;
        let end = first + (last / PAGE - at / PAGE) + 1;
        Some((entry, first..end))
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
