//! The flag a `CancelRequest` sets.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Set when a `CancelRequest` names this session; the engine checks it while it runs.
#[derive(Clone, Default)]
pub struct CancelFlag(Arc<Cancel>);

#[derive(Default)]
struct Cancel {
    set: AtomicBool,
    wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl CancelFlag {
    /// A flag that is not set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the running statement to stop.
    pub fn cancel(&self) {
        self.0.set.store(true, Ordering::Release);
        if let Some(wake) = self.0.wake.get() {
            wake();
        }
    }

    /// Runs `wake`, on the canceller's thread, each time a cancel arrives: for a session that
    /// waits rather than looks. The first call decides.
    pub fn on_cancel(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.0.wake.set(Box::new(wake));
    }

    /// True once cancelled and not yet cleared.
    pub fn is_cancelled(&self) -> bool {
        self.0.set.load(Ordering::Acquire)
    }

    /// Whether `other` is a clone of this one.
    pub fn is_same(&self, other: &CancelFlag) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Clears the flag before the next command.
    pub fn clear(&self) {
        self.0.set.store(false, Ordering::Release);
    }
}

impl std::fmt::Debug for CancelFlag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CancelFlag")
            .field(&self.is_cancelled())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_flag_sets_and_clears() {
        let f = CancelFlag::new();
        let g = f.clone();
        assert!(!f.is_cancelled());
        g.cancel();
        assert!(f.is_cancelled());
        assert_eq!(format!("{f:?}"), "CancelFlag(true)");
        f.clear();
        assert!(!g.is_cancelled());
        let woken = Arc::new(AtomicBool::new(false));
        let w = Arc::clone(&woken);
        f.on_cancel(move || w.store(true, Ordering::Relaxed));
        f.on_cancel(|| unreachable!("the first hook decides"));
        g.cancel();
        assert!(woken.load(Ordering::Relaxed) && f.is_cancelled());
    }
}
