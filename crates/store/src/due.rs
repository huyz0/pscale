//! When the clocks let the next commit of a spread database be answered and shown (decision OQ-65): sooner
//! than a tick, for most of them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::Thread;
use std::time::Duration;

use pscale_sim::SimTime;

use crate::group::State;
use crate::store::{QUICK, Shared, Store};

/// Nothing waits for the clocks.
const NEVER: u64 = u64::MAX;

/// When to call [`Store::show`], for the thread that does.
pub(crate) struct Due {
    /// By the store's clock, in nanoseconds. It is written under the lock.
    at: AtomicU64,
    by: OnceLock<Shower>,
}

/// Who calls [`Store::show`].
struct Shower {
    thread: Thread,
    sleep: Box<dyn Fn(Duration) + Send + Sync>,
    all: Weak<Shared>,
}

impl Default for Due {
    fn default() -> Self {
        Self {
            at: AtomicU64::new(NEVER),
            by: OnceLock::new(),
        }
    }
}

#[cfg(test)]
impl Due {
    /// As if nothing was noted yet.
    pub(crate) fn forget(&self) {
        self.at.store(NEVER, Ordering::Relaxed);
    }
}

impl Shared {
    /// Notes what `state` found to wait for the clocks. True if the thread is to hear of it, once the lock
    /// is free: it sleeps longer. While a flush that should be short is under way that waits: who writes it looks
    /// again when it is done, and to wake a thread for the same costs more than that.
    pub(crate) fn note_due(&self, state: &mut State) -> bool {
        if state.flushing && state.brief {
            return false;
        }
        let (Some(ts), Some(error)) = (state.shows.take(), self.clock.error) else {
            return false;
        };
        // The clock reads whole microseconds, and has to be past it.
        let past = SimTime::from_nanos((ts.micros() + 1).saturating_mul(1_000)) + error;
        let at = past.as_nanos();
        let sooner = at < self.due.at.load(Ordering::Relaxed);
        if sooner {
            self.due.at.store(at, Ordering::Relaxed);
        }
        sooner
    }

    /// Has what is due soon shown then: by this thread if it is `idle`, which sleeps until then, if that is no
    /// longer than a flush may keep it. To wake another, have that sleep and wake a session's thread takes several
    /// times the CPU. It does so once: what waits after that is left to the thread, or this one would go on for others.
    pub(crate) fn wake_due(&self, idle: bool) {
        let Some(by) = self.due.by.get() else {
            return;
        };
        let wait = self.shown_in().unwrap_or_default();
        if !idle || wait > QUICK {
            by.thread.unpark();
            return;
        }
        if let Some(all) = by.all.upgrade() {
            (by.sleep)(wait);
            // Showing is the same for every group and term.
            let (at, term) = (0, None);
            Store { all, at, term }.show();
        }
    }

    fn shown_in(&self) -> Option<Duration> {
        let at = self.due.at.load(Ordering::Relaxed);
        (at != NEVER).then(|| SimTime::from_nanos(at).since(self.clock.now()))
    }
}

impl Store {
    /// How long until [`Store::show`] is to be called; none if nothing waits for the clocks.
    pub fn shown_in(&self) -> Option<Duration> {
        self.all.shown_in()
    }

    /// `thread` calls [`Store::show`] when it is time, and is unparked when that comes sooner than it was
    /// told. For a time as short as a quick flush who hears from other nodes calls `sleep` instead, which is to
    /// be exact, and shows it itself. Without this, such commits are answered by the next tick, or whoever comes
    /// before.
    pub fn shown_by(&self, thread: Thread, sleep: impl Fn(Duration) + Send + Sync + 'static) {
        let _ = self.all.due.by.set(Shower {
            thread,
            sleep: Box::new(sleep),
            all: Arc::downgrade(&self.all),
        });
    }

    /// Answers and shows the commits that every clock is past now.
    pub fn show(&self) {
        let mut g = self.lock();
        self.all.due.at.store(NEVER, Ordering::Relaxed);
        if g.stopped {
            return;
        }
        self.keep_time(&mut g);
        self.all.clock.tell_all(&mut g.groups);
        g.settle_all();
        g.carry();
        drop(self.write(g));
    }
}
