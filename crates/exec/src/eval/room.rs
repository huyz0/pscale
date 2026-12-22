//! Room for a computed string column in the query's memory budget. A
//! column's text is seldom longer than what it is computed from, but
//! `char(n)` pads a byte to `n`: a large column is reserved before it is
//! built, and holds its reservation until it is dropped.

use crate::batch::Charge;
use crate::error::Result;
use crate::memory::{MemoryBudget, Reservation};

/// A column's bytes that are not counted, so that ordinary batches need no
/// reservation: 128 bytes a row.
pub(super) const FREE: usize = 256 << 10;

/// The reservation of one column while it is built.
pub(super) struct Room<'a> {
    budget: Option<&'a MemoryBudget>,
    held: Option<Reservation>,
}

impl<'a> Room<'a> {
    /// Room in `budget`; without one nothing is counted.
    pub(super) fn new(budget: Option<&'a MemoryBudget>) -> Room<'a> {
        Room { budget, held: None }
    }

    /// Makes room for `bytes` in all, or fails with `53200`. Grown in
    /// powers of two, as the buffer grows.
    pub(super) fn fit(&mut self, bytes: usize) -> Result<()> {
        let (Some(budget), true) = (self.budget, bytes > FREE) else {
            return Ok(());
        };
        let held = self.held.get_or_insert_with(|| budget.reservation());
        if bytes > held.bytes() {
            held.resize(bytes.next_power_of_two())?;
        }
        Ok(())
    }

    /// The reservation, for the finished column to hold.
    pub(super) fn charge(self) -> Option<Charge> {
        self.held.map(Charge::new)
    }
}
