//! A query's memory budget (OQ-53): an operator that keeps rows (a hash
//! table, a sort buffer, a join's build side) reserves their bytes first
//! and fails with `53200` past the budget, as Postgres fails when
//! `work_mem`-bounded memory cannot spill. A reservation gives its bytes
//! back when dropped, so the budget reads 0 once the operators are gone.

use std::cell::Cell;
use std::rc::Rc;

use crate::error::{ExecError, Result, SqlState};

/// One query's budget, shared by its operators (one thread runs a query's
/// operator tree, so the count needs no atomics).
#[derive(Clone, Debug)]
pub struct MemoryBudget {
    inner: Rc<Inner>,
}

#[derive(Debug)]
struct Inner {
    limit: usize,
    used: Cell<usize>,
}

impl MemoryBudget {
    /// A budget of `limit` bytes.
    pub fn new(limit: usize) -> MemoryBudget {
        MemoryBudget {
            inner: Rc::new(Inner {
                limit,
                used: Cell::new(0),
            }),
        }
    }

    /// Bytes reserved now.
    pub fn used(&self) -> usize {
        self.inner.used.get()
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
    /// Reserves `n` more bytes, or fails with `53200` leaving the
    /// reservation as it was.
    pub fn grow(&mut self, n: usize) -> Result<()> {
        let inner = &self.budget.inner;
        let used = inner.used.get();
        match used.checked_add(n).filter(|&u| u <= inner.limit) {
            Some(u) => {
                inner.used.set(u);
                self.bytes += n;
                Ok(())
            }
            None => Err(ExecError::new(
                SqlState::OutOfMemory,
                format!(
                    "out of memory: the query's budget of {} bytes is used up",
                    inner.limit
                ),
            )),
        }
    }

    /// Grows or shrinks to exactly `n` bytes.
    pub fn resize(&mut self, n: usize) -> Result<()> {
        if n >= self.bytes {
            self.grow(n - self.bytes)
        } else {
            let inner = &self.budget.inner;
            inner.used.set(inner.used.get() - (self.bytes - n));
            self.bytes = n;
            Ok(())
        }
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let inner = &self.budget.inner;
        inner.used.set(inner.used.get() - self.bytes);
    }
}
