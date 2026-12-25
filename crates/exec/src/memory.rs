//! A query's memory budget (OQ-53): an operator that keeps rows (a hash
//! table, a sort buffer, a join's build side) reserves their bytes first
//! and fails with `53200` past the budget, as Postgres fails when
//! `work_mem`-bounded memory cannot spill. A reservation gives its bytes
//! back when dropped, so the budget reads 0 once the operators are gone.
//! On a server budgets come from one [`Pool`], which bounds their sum.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use crate::error::{ExecError, Result, SqlState};

mod pool;
#[cfg(test)]
mod pool_tests;

pub use pool::{Pool, Share};

/// One query's budget, shared by its operators, on all the threads that run
/// them. They change it a few times a batch at most, so the count is one
/// atomic.
#[derive(Clone, Debug)]
pub struct MemoryBudget {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    limit: usize,
    used: AtomicUsize,
    /// Where its bytes come from, unless only `limit` counts.
    taken: Option<pool::Taken>,
}

impl Inner {
    fn free(&self, n: usize) {
        self.used.fetch_sub(n, SeqCst);
        if let Some(taken) = &self.taken {
            taken.trim(&self.used);
        }
    }
}

#[cold]
fn used_up(what: &str, bytes: usize) -> ExecError {
    let e = format!("out of memory: {what} of {bytes} bytes is used up");
    ExecError::new(SqlState::OutOfMemory, e)
}

impl MemoryBudget {
    /// A budget of `limit` bytes that no pool counts.
    pub fn new(limit: usize) -> MemoryBudget {
        Self::from_pool(limit, None)
    }

    fn from_pool(limit: usize, taken: Option<pool::Taken>) -> MemoryBudget {
        MemoryBudget {
            inner: Arc::new(Inner {
                limit,
                used: AtomicUsize::new(0),
                taken,
            }),
        }
    }

    /// Bytes reserved now.
    pub fn used(&self) -> usize {
        self.inner.used.load(SeqCst)
    }

    /// Whether `n` bytes more are over its own limit, whatever its pool has.
    pub fn is_over(&self, n: usize) -> bool {
        self.used().saturating_add(n) > self.inner.limit
    }

    /// Gives its pool back what it kept for more: for a session that waits for its client.
    pub fn rest(&self) {
        if let Some(taken) = &self.inner.taken {
            taken.rest(&self.inner.used);
        }
    }

    /// The budget's size.
    pub fn limit(&self) -> usize {
        self.inner.limit
    }

    /// An empty reservation to grow.
    pub fn reservation(&self) -> Reservation {
        Reservation {
            budget: self.clone(),
            bytes: 0,
        }
    }
}

/// Bytes an operator holds against a budget.
#[derive(Debug)]
pub struct Reservation {
    budget: MemoryBudget,
    bytes: usize,
}

impl Reservation {
    /// The budget.
    pub(crate) fn budget(&self) -> &MemoryBudget {
        &self.budget
    }

    /// An empty one against the same budget.
    pub fn another(&self) -> Reservation {
        self.budget.reservation()
    }

    /// Reserves `n` more bytes, or fails with `53200` leaving the
    /// reservation as it was.
    pub fn grow(&mut self, n: usize) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let inner = &self.budget.inner;
        let fits = |used: usize| used.checked_add(n).filter(|&u| u <= inner.limit);
        let Ok(before) = inner.used.fetch_update(SeqCst, SeqCst, fits) else {
            return Err(used_up("the query's budget", inner.limit));
        };
        if let Some(taken) = &inner.taken
            && !taken.cover(before + n, &inner.used)
        {
            inner.free(n);
            return Err(used_up("the memory for all queries", taken.pool()));
        }
        self.bytes += n;
        Ok(())
    }

    /// Grows or shrinks to exactly `n` bytes.
    pub fn resize(&mut self, n: usize) -> Result<()> {
        if n >= self.bytes {
            self.grow(n - self.bytes)
        } else {
            self.budget.inner.free(self.bytes - n);
            self.bytes = n;
            Ok(())
        }
    }

    /// One of nothing against the same budget.
    pub(crate) fn none(&self) -> Reservation {
        self.budget.reservation()
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.inner.free(self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::MemoryBudget;
    use crate::error::SqlState;

    /// Reservations share one count: growing, shrinking, refusing and
    /// dropping each move `used` by exactly their bytes.
    #[test]
    fn reservations_move_the_shared_count_by_their_bytes() {
        let budget = MemoryBudget::new(1000);
        assert_eq!((budget.used(), budget.limit()), (0, 1000));
        let mut a = budget.reservation();
        let mut b = budget.reservation();
        a.grow(600).unwrap();
        b.resize(300).unwrap();
        assert_eq!((a.bytes(), b.bytes(), budget.used()), (600, 300, 900));
        let err = b.grow(101).unwrap_err();
        assert_eq!(err.state, SqlState::OutOfMemory);
        assert_eq!((b.bytes(), budget.used()), (300, 900));
        a.resize(250).unwrap();
        assert_eq!((a.bytes(), budget.used()), (250, 550));
        b.resize(750).unwrap();
        assert_eq!((b.bytes(), budget.used()), (750, 1000));
        drop(a);
        assert_eq!(budget.used(), 750);
        drop(b);
        assert_eq!(budget.used(), 0);
    }
}
