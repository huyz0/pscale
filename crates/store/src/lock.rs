//! The store's lock. Reads that change nothing share it; whoever needs it alone is let in at once,
//! as long reads look whether someone asks.

use std::hint::spin_loop;
use std::sync::TryLockError;
use std::sync::atomic::{AtomicU32, Ordering};

use pscale_txn::Engine;

use crate::locked::Locked;
use crate::store::Store;

/// How many ask for the lock alone, on a cache line of its own: readers look at it often.
#[derive(Default)]
#[repr(align(128))]
pub(crate) struct Asking(AtomicU32);

/// How often a thread looks for the lock before it sleeps: for some microseconds, in which the
/// readers that hold it let it go ([`Store::is_asked`]).
const LOOKS: u32 = 20;

impl Asking {
    pub(crate) fn raise(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn lower(&self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Store {
    pub(crate) fn lock(&self) -> Locked<'_> {
        let state = &self.all.state;
        let mut got = state.try_write();
        if matches!(got, Err(TryLockError::WouldBlock)) {
            let asking = &self.all.asking;
            asking.raise();
            for _ in 0..LOOKS {
                got = state.try_write();
                if !matches!(got, Err(TryLockError::WouldBlock)) {
                    break;
                }
                (0..16).for_each(|_| spin_loop());
            }
            if matches!(got, Err(TryLockError::WouldBlock)) {
                got = state.write().map_err(TryLockError::Poisoned);
            }
            asking.lower();
        }
        let mut state = got.unwrap_or_else(|e| {
            let TryLockError::Poisoned(poisoned) = e else {
                unreachable!("waited for");
            };
            // The panic may have left the engine half changed: nobody uses it again, and
            // whoever waits is told.
            let mut g = poisoned.into_inner();
            if !g.stopped {
                g.stop();
            }
            g
        });
        state.woke = false;
        Locked {
            state: Some(state),
            all: &self.all,
            idle: false,
        }
    }

    /// Whether someone waits for the lock alone: a long read stops then, and goes on after.
    pub(crate) fn is_asked(&self) -> bool {
        self.all.asking.0.load(Ordering::Relaxed) > 0
    }

    /// A read that changes nothing, beside others like it; `None` where `f` says that it has more
    /// to do, or the store does not serve.
    pub(crate) fn shared<R>(&self, f: impl FnOnce(&Engine) -> Option<R>) -> Option<R> {
        // Who asks for it alone goes first.
        for _ in 0..LOOKS {
            if !self.is_asked() {
                break;
            }
            (0..16).for_each(|_| spin_loop());
        }
        let s = self.all.state.read().ok()?;
        if s.stopped || self.all.member.as_ref().is_some_and(|m| m.is_late(&s)) {
            return None;
        }
        f(s.groups[self.at].replica.shared()?)
    }
}
