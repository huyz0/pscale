//! Work that falls into steps which anyone may take in any order, over data
//! that all of them share. The query's own thread takes steps too, so they
//! are done with or without helpers, and a helper leaves after any.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};

use super::{Help, Shared, Watch};
use crate::error::{ExecError, Result, SqlState};
use crate::ops::Context;

/// What the steps are.
pub(crate) trait Steps: Send + Sync + 'static {
    /// How many.
    fn count(&self) -> usize;

    /// Takes step `i`, which nobody else does.
    fn step(&self, i: usize);
}

/// What one step leaves, taken when all are done.
pub(crate) struct Slot<T>(Mutex<T>);

impl<T: Default> Slot<T> {
    /// Of `n` steps, each to leave something.
    pub(crate) fn some(n: usize) -> Vec<Slot<T>> {
        (0..n).map(|_| Slot(Mutex::default())).collect()
    }

    pub(crate) fn set(&self, value: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = value;
    }

    pub(crate) fn into(self) -> T {
        self.0.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Taken<S> {
    steps: S,
    count: usize,
    next: AtomicUsize,
    done: AtomicUsize,
}

impl<S: Steps> Taken<S> {
    /// Takes the next step; false if none is left.
    fn step(&self) -> bool {
        let i = self.next.fetch_add(1, SeqCst);
        if i < self.count {
            self.steps.step(i);
            self.done.fetch_add(1, SeqCst);
        }
        i < self.count
    }
}

impl<S: Steps> Help for Taken<S> {
    fn help(&self, stay: &mut dyn FnMut() -> bool) {
        while self.step() && stay() {}
    }
}

/// Takes every step, with helpers while cores are idle, and gives the data back.
pub(crate) fn take<S: Steps>(
    steps: S,
    shared: &Shared,
    watch: &mut Watch,
    cx: &Context<'_>,
) -> Result<S> {
    let count = steps.count();
    let all = Arc::new(Taken {
        steps,
        count,
        next: AtomicUsize::new(0),
        done: AtomicUsize::new(0),
    });
    let work: Arc<dyn Help> = Arc::clone(&all) as _;
    let helpers = &shared.helpers;
    let left = Dismiss(&*all, &work, shared);
    let stopped = loop {
        if let Err(e) = cx.check() {
            break Err(e);
        }
        if watch.calm(helpers) && all.next.load(SeqCst) + 1 < count {
            helpers.crew.call(&work, helpers.most);
        }
        if !all.step() {
            break Ok(());
        }
    };
    drop(left);
    drop(work);
    stopped?;
    // A helper's panic ends its thread's turn and leaves its step undone.
    let whole = all.done.load(SeqCst) == count;
    let steps = Arc::try_unwrap(all).ok().filter(|_| whole);
    let lost = || ExecError::new(SqlState::InternalError, "a thread of the query panicked");
    Ok(steps.ok_or_else(lost)?.steps)
}

/// Lets nobody begin another step, and waits for those begun, also when a
/// step of the query's own thread panics.
struct Dismiss<'a, S: Steps>(&'a Taken<S>, &'a Arc<dyn Help>, &'a Shared);

impl<S: Steps> Drop for Dismiss<'_, S> {
    fn drop(&mut self) {
        self.0.next.fetch_max(self.0.count, SeqCst);
        self.2.helpers.crew.dismiss(self.1);
    }
}

#[cfg(test)]
mod tests;
