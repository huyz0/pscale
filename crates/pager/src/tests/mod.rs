//! Spaces whose source the test holds in its hand: what readers find, what stays, what fails.

mod budget;
mod closing;
mod failing;
mod reading;
mod refused;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{Fill, Group, PAGE, PageError, Pager, Settings, Source, Space};

/// What the source does with a fetch.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// Puts the pages, before `fetch` returns.
    Now,
    /// Keeps them until the test asks.
    Hold,
    Fail,
    Panic,
}

/// Pages that are full of bytes that say which page they are.
struct Pages {
    seed: u8,
    mode: Mutex<Mode>,
    held: Mutex<Vec<Fill>>,
    /// The pages of each fetch.
    fetches: Mutex<Vec<Vec<usize>>>,
    wiped: AtomicUsize,
    /// Whether every page that was wiped had bytes in it.
    whole: AtomicBool,
}

impl Pages {
    fn new(seed: u8, mode: Mode) -> Arc<Self> {
        Arc::new(Self {
            seed,
            mode: Mutex::new(mode),
            held: Mutex::default(),
            fetches: Mutex::default(),
            wiped: AtomicUsize::new(0),
            whole: AtomicBool::new(true),
        })
    }

    fn page(&self, page: usize) -> Vec<u8> {
        vec![byte(self.seed, page); PAGE]
    }

    fn become_(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn put(&self, fill: Fill) {
        let bytes = self.page(fill.page());
        fill.put(&bytes);
    }

    /// Puts all that is held.
    fn release(&self) {
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        held.into_iter().for_each(|fill| self.put(fill));
    }

    fn held(&self) -> usize {
        self.held.lock().unwrap().len()
    }

    fn fetches(&self) -> Vec<Vec<usize>> {
        self.fetches.lock().unwrap().clone()
    }

    fn wiped(&self) -> usize {
        assert!(self.whole.load(Ordering::SeqCst), "a page was not there");
        self.wiped.load(Ordering::SeqCst)
    }
}

impl Source for Pages {
    fn fetch(&self, pages: Vec<Fill>) {
        let which = pages.iter().map(Fill::page).collect();
        self.fetches.lock().unwrap().push(which);
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode::Now => pages.into_iter().for_each(|fill| self.put(fill)),
            Mode::Hold => self.held.lock().unwrap().extend(pages),
            Mode::Fail => {
                for fill in pages {
                    fill.fail(PageError::new("the store is away"));
                }
            }
            Mode::Panic => panic!("a source that panics"),
        }
    }

    fn wipe(&self, page: &mut [u8]) {
        if page.len() != PAGE || page.contains(&0) {
            self.whole.store(false, Ordering::SeqCst);
        }
        page.fill(0);
        self.wiped.fetch_add(1, Ordering::SeqCst);
    }
}

/// Never 0, which is what a page that was not read has.
fn byte(seed: u8, page: usize) -> u8 {
    (usize::from(seed) + page * 7) as u8 | 1
}

/// No limit that a test meets, and no refusal after a failure.
const PATIENT: Settings = Settings {
    limit: Duration::from_secs(60),
    retry: Duration::ZERO,
    locked: true,
};

fn group(pages: usize, settings: Settings) -> Group {
    Pager::get().expect("a pager").group(pages, settings)
}

fn space(group: &Group, source: &Arc<Pages>, pages: usize) -> Space {
    let source = Arc::clone(source);
    group.space(source, pages, []).expect("a space")
}

#[allow(unsafe_code)]
fn bytes(space: &Space) -> &[u8] {
    // SAFETY: the tests only compare what they find.
    unsafe { space.bytes() }
}

/// What a reader finds in `page`: its first byte, its last, and one between.
fn read(space: &Space, page: usize) -> [u8; 3] {
    let bytes = &bytes(space)[page * PAGE..(page + 1) * PAGE];
    [bytes[0], bytes[PAGE / 2 + 1], bytes[PAGE - 1]]
}

fn right(seed: u8, page: usize) -> [u8; 3] {
    [byte(seed, page); 3]
}

/// Waits until `done`, which another thread brings about.
fn until(what: &str, done: impl Fn() -> bool) {
    let begin = Instant::now();
    while !done() {
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        std::thread::sleep(Duration::from_micros(200));
    }
}
