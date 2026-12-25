//! What all queries of a node may keep in memory together. A budget takes its bytes from the pool
//! before it hands them to an operator, a good part at a time, so that a query rarely touches what all
//! cores share.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::MemoryBudget;

/// Bytes that budgets take from the pool at least, and round up to.
const LEAST: usize = 8 << 10;
/// At most so many bytes a budget keeps of those it had while nothing is reserved, until
/// [`MemoryBudget::rest`]: an operator that fills and empties with each batch or row would write what all
/// cores share each time.
const SPARE: usize = 64 << 10;
/// A database may hold this many times what it leaves: 80% of the pool while it is alone, 44% each if
/// there are two. So one that takes all it can still leaves room for the next. Those that come one after
/// the other, each to take all it can, get 80%, 16%, 3.2% and so on.
const OF_WHAT_IS_LEFT: usize = 4;

/// A fixed number of bytes for all budgets that come from it.
#[derive(Debug)]
pub struct Pool {
    limit: usize,
    left: AtomicUsize,
}

impl Pool {
    /// A pool of `limit` bytes.
    pub fn new(limit: usize) -> Arc<Pool> {
        Arc::new(Pool {
            limit,
            left: AtomicUsize::new(limit),
        })
    }

    /// Bytes that no budget holds.
    pub fn left(&self) -> usize {
        self.left.load(SeqCst)
    }

    /// One more database that shares it.
    pub fn share(self: &Arc<Self>) -> Arc<Share> {
        Arc::new(Share {
            pool: Arc::clone(self),
            held: AtomicUsize::new(0),
        })
    }
}

/// What the budgets of one database hold of a pool.
#[derive(Debug)]
pub struct Share {
    pool: Arc<Pool>,
    held: AtomicUsize,
}

impl Share {
    /// A budget of `limit` bytes, as far as the pool has them.
    pub fn budget(self: &Arc<Self>, limit: usize) -> MemoryBudget {
        MemoryBudget::from_pool(limit, Some(Taken::new(self, limit)))
    }

    /// Takes `n` bytes, or none.
    fn take(&self, n: usize) -> bool {
        // Two at once may each see less than both have then. What is left counts exactly.
        let fits = |left: usize| {
            let left = left.checked_sub(n)?;
            let held = self.held.load(SeqCst).saturating_add(n);
            (held <= left.saturating_mul(OF_WHAT_IS_LEFT)).then_some(left)
        };
        let taken = self.pool.left.fetch_update(SeqCst, SeqCst, fits).is_ok();
        if taken {
            self.held.fetch_add(n, SeqCst);
        }
        taken
    }

    fn give(&self, n: usize) {
        self.held.fetch_sub(n, SeqCst);
        self.pool.left.fetch_add(n, SeqCst);
    }
}

/// What one budget holds of its share.
#[derive(Debug)]
pub(super) struct Taken {
    share: Arc<Share>,
    /// What the budget may use at most.
    limit: usize,
    /// At least what the budget's reservations have, but for one that is still in [`Taken::cover`].
    bytes: AtomicUsize,
    /// Held to change `bytes`.
    changing: Mutex<()>,
}

impl Taken {
    pub(super) fn new(share: &Arc<Share>, limit: usize) -> Taken {
        Taken {
            share: Arc::clone(share),
            limit,
            bytes: AtomicUsize::new(0),
            changing: Mutex::default(),
        }
    }

    /// Bytes of the whole pool.
    pub(super) fn pool(&self) -> usize {
        self.share.pool.limit
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes sure of `used` bytes, which `now` has counted already. False if the pool doesn't have them.
    pub(super) fn cover(&self, used: usize, now: &AtomicUsize) -> bool {
        used <= self.bytes.load(SeqCst) || self.more(used, now)
    }

    #[cold]
    fn more(&self, used: usize, now: &AtomicUsize) -> bool {
        let _one = self.changing();
        let held = self.bytes.load(SeqCst);
        // Others may have given back since, or asked for more: they come here themselves.
        let used = used.min(now.load(SeqCst));
        let Some(need) = used.checked_sub(held).filter(|&n| n > 0) else {
            return true;
        };
        let good = need.max(held / 4).max(LEAST);
        let good = good.min(self.limit.saturating_sub(held)).max(need);
        let taken = [good, need].into_iter().find(|&n| self.share.take(n));
        self.bytes.fetch_add(taken.unwrap_or(0), SeqCst);
        taken.is_some()
    }

    /// Gives back most of what is not used, if it is much. `now` is what is used.
    pub(super) fn trim(&self, now: &AtomicUsize) {
        self.keep(
            now,
            |used| (used + used / 4).max(SPARE),
            |used| 2 * used + SPARE,
        );
    }

    /// Gives back all that is not used.
    pub(super) fn rest(&self, now: &AtomicUsize) {
        self.keep(now, |used| used, |used| used);
    }

    /// Holds no more than what `keep` says of what is used, if it is more than `most` says.
    pub(super) fn keep(
        &self,
        now: &AtomicUsize,
        keep: impl Fn(usize) -> usize,
        most: impl Fn(usize) -> usize,
    ) {
        let much = |used: usize, held: usize| held > most(used);
        if !much(now.load(SeqCst), self.bytes.load(SeqCst)) {
            return;
        }
        let _one = self.changing();
        let (used, held) = (now.load(SeqCst), self.bytes.load(SeqCst));
        if !much(used, held) {
            return;
        }
        let keep = keep(used);
        // Said first and looked at after: whoever reserves counts first and looks here after.
        self.bytes.store(keep, SeqCst);
        let kept = now.load(SeqCst).clamp(keep, held);
        self.bytes.store(kept, SeqCst);
        self.share.give(held - kept);
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.share.give(*self.bytes.get_mut());
    }
}
