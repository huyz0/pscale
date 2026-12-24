//! When the clocks let the next commit of a spread database be answered and shown (decision OQ-65): sooner
//! than a tick, for most of them.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::Thread;
use std::time::Duration;

use pscale_sim::SimTime;

use crate::group::State;
use crate::store::{Shared, Store};

/// Nothing waits for the clocks.
const NEVER: u64 = u64::MAX;

/// When to call [`Store::show`], for the thread that does.
pub(crate) struct Due {
    /// By the store's clock, in nanoseconds. It is written under the lock.
    at: AtomicU64,
    thread: OnceLock<Thread>,
}

impl Default for Due {
    fn default() -> Self {
        Self {
            at: AtomicU64::new(NEVER),
            thread: OnceLock::new(),
        }
    }
}

impl Shared {
    /// Notes what `state` found to wait for the clocks. True if the thread is to hear of it, once the lock
    /// is free: it sleeps longer. While a short flush is under way that waits: who writes it looks again when
    /// it is done, and to wake a thread for the same costs more than that.
    pub(crate) fn note_due(&self, state: &mut State) -> bool {
        if state.flushing && state.quick {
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

    pub(crate) fn wake_due(&self) {
        self.due.thread.get().into_iter().for_each(Thread::unpark);
    }
}

impl Store {
    /// How long until [`Store::show`] is to be called; none if nothing waits for the clocks.
    pub fn shown_in(&self) -> Option<Duration> {
        let at = self.all.due.at.load(Ordering::Relaxed);
        (at != NEVER).then(|| SimTime::from_nanos(at).since(self.all.clock.now()))
    }

    /// `thread` calls [`Store::show`] when it is time, and is unparked when that comes sooner than it was
    /// told. Without one, such commits are answered by the next tick, or whoever comes before.
    pub fn shown_by(&self, thread: Thread) {
        let _ = self.all.due.thread.set(thread);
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
        for at in 0..g.groups.len() {
            g.settle(at);
        }
        g.carry();
        self.write(g);
    }
}
