//! What a transaction's session waits on: it is told the outcome of its commit where it waits, so
//! that it needs no turn at the store to learn it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::StoreError;
use crate::bell::Bell;

/// One transaction's place to wait. The store changes it under its lock.
#[derive(Default)]
pub(crate) struct Waiter {
    bell: Bell,
    /// Its commit's.
    outcome: OnceLock<Result<(), StoreError>>,
    /// It was asked to write the next flush.
    writes: AtomicBool,
    /// Its transaction failed to end a deadlock.
    victim: AtomicBool,
}

impl Waiter {
    /// Until something it waits for may have happened.
    pub(crate) async fn woken(&self) {
        self.bell.heard().await;
    }

    /// Tries `attempt` until it gives something, beside other threads of the transaction that do
    /// ([`Bell::until`]).
    pub(crate) async fn until<T, E>(
        &self,
        attempt: impl FnMut() -> Result<Option<T>, E>,
    ) -> Result<T, E> {
        self.bell.until(attempt).await
    }

    pub(crate) fn wake(&self) {
        self.bell.ring();
    }

    /// Tells it that its transaction failed to end a deadlock over groups.
    pub(crate) fn pick(&self) {
        self.victim.store(true, Ordering::Release);
        self.wake();
    }

    /// Whether it was told so since it last looked.
    pub(crate) fn is_victim(&self) -> bool {
        self.victim.swap(false, Ordering::AcqRel)
    }

    /// Asks it to write the next flush.
    pub(crate) fn hand_over(&self) {
        self.writes.store(true, Ordering::Release);
        self.wake();
    }

    pub(crate) fn is_asked(&self) -> bool {
        self.writes.load(Ordering::Acquire)
    }

    /// Whether it was asked to since it last looked: then it writes, or asks another.
    pub(crate) fn takes_over(&self) -> bool {
        self.writes.swap(false, Ordering::AcqRel)
    }

    /// Tells it its commit's outcome.
    pub(crate) fn tell(&self, outcome: Result<(), StoreError>) {
        // A commit has one: the store forgets the session with it.
        let _ = self.outcome.set(outcome);
        self.wake();
    }

    pub(crate) fn outcome(&self) -> Option<Result<(), StoreError>> {
        self.outcome.get().copied()
    }
}
