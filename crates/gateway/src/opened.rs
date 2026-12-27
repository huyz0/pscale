//! The databases that are open in one term of a group: each at most once, from its first use until
//! nobody has used it for a while.

use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::atomic::{Ordering::Acquire, fence};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::OnceCell;

/// How many databases a sweep looks at before it lets others have the lock.
const STEP: usize = 1_024;

/// What may be used by others than those who have it from [`Opened`].
pub(crate) trait Used {
    /// Whether anything of it is in use by somebody who has not the whole.
    fn is_used(&self) -> bool;
    /// Whether nothing of it has to be written before it may go.
    fn is_settled(&self) -> bool;
}

/// One database. Whoever opens or takes it holds on to `db` until it has what is in there.
struct Slot<T> {
    db: Arc<OnceCell<Arc<T>>>,
    /// The time of the first sweep that found it unused, if nobody asked for it since.
    idle: Option<Duration>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Slot {
            db: Arc::default(),
            idle: None,
        }
    }
}

impl<T: Used> Slot<T> {
    fn is_used(&self) -> bool {
        let held = |db: &Arc<T>| Arc::strong_count(db) > 1 || db.is_used();
        Arc::strong_count(&self.db) > 1 || self.db.get().is_some_and(held)
    }

    /// Whether it is unused for `after` by the sweep at `now`.
    fn is_over(&mut self, now: Duration, after: Duration) -> bool {
        if self.is_used() {
            self.idle = None;
            return false;
        }
        let since = *self.idle.get_or_insert(now);
        now.saturating_sub(since) >= after
    }

    /// Takes the database out, for good; the slot comes back if somebody has it after all.
    fn close(self) -> Result<Option<T>, Self> {
        let idle = self.idle;
        let back = |db| Slot { db, idle };
        let Some(open) = Arc::try_unwrap(self.db).map_err(back)?.into_inner() else {
            return Ok(None);
        };
        let back = |open| back(Arc::new(OnceCell::new_with(Some(open))));
        let db = Arc::try_unwrap(open).map_err(back)?;
        if db.is_used() {
            return Err(back(Arc::new(db)));
        }
        // What the last to let go of a part of it did comes before what follows.
        fence(Acquire);
        Ok(Some(db))
    }
}

/// The open databases, by id.
pub(crate) struct Opened<T>(Mutex<BTreeMap<u64, Slot<T>>>);

impl<T> Default for Opened<T> {
    fn default() -> Self {
        Opened(Mutex::default())
    }
}

impl<T: Used> Opened<T> {
    fn all(&self) -> MutexGuard<'_, BTreeMap<u64, Slot<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Database `id`, by `open` if it is not open. Of those who ask at once one opens it; the next
    /// does if that fails or is given up.
    pub(crate) async fn get<E>(
        &self,
        id: u64,
        open: impl AsyncFnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E> {
        let db = {
            let mut all = self.all();
            let slot = all.entry(id).or_default();
            slot.idle = None;
            Arc::clone(&slot.db)
        };
        let open = async || open().await.map(Arc::new);
        db.get_or_try_init(open).await.cloned()
    }

    /// Closes those that nobody has used for `after`, by sweeps of which this one is at `now`: how
    /// many, and those that would be if they were settled. A use that began and ended between two sweeps counts too.
    pub(crate) fn close_idle(&self, now: Duration, after: Duration) -> (usize, Vec<Arc<T>>) {
        let (mut from, mut closed, mut unsettled) = (Unbounded, 0, Vec::new());
        loop {
            // Dropped once the lock is free: a catalog is many small pieces.
            let mut out = Vec::new();
            let mut all = self.all();
            let mut over = Vec::new();
            let mut seen = 0;
            for (id, slot) in all.range_mut((from, Unbounded)).take(STEP) {
                (seen, from) = (seen + 1, Excluded(*id));
                if !slot.is_over(now, after) {
                    continue;
                }
                match slot.db.get().filter(|db| !db.is_settled()) {
                    Some(db) => unsettled.push(Arc::clone(db)),
                    None => over.push(*id),
                }
            }
            for id in over {
                match all.remove(&id).map(Slot::close) {
                    Some(Ok(db)) => out.extend(db),
                    Some(Err(slot)) => drop(all.insert(id, slot)),
                    None => {}
                }
            }
            drop(all);
            closed += out.len();
            if seen < STEP {
                return (closed, unsettled);
            }
        }
    }

    /// Those of the open ones for which `is` says so.
    pub(crate) fn those(&self, is: impl Fn(&T) -> bool) -> Vec<Arc<T>> {
        let (mut from, mut out) = (Unbounded, Vec::new());
        loop {
            let all = self.all();
            let mut seen = 0;
            for (id, slot) in all.range((from, Unbounded)).take(STEP) {
                (seen, from) = (seen + 1, Excluded(*id));
                out.extend(slot.db.get().filter(|db| is(db)).cloned());
            }
            if seen < STEP {
                return out;
            }
        }
    }

    /// How many are open.
    pub(crate) fn len(&self) -> usize {
        self.all().values().filter(|s| s.db.initialized()).count()
    }
}

#[cfg(test)]
#[path = "opened/tests.rs"]
mod tests;
