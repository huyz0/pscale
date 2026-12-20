//! Counts every attempt that reaches the store, by kind, so cost is measured rather than
//! estimated. One meter per node: its counters scale with nodes, never with databases.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::Op;

/// Per-node request counters. Every attempt counts once, retries and hedges included, because
/// S3 bills each.
#[derive(Debug, Default)]
pub struct Meter {
    requests: [AtomicU64; 5],
    errors: [AtomicU64; 5],
    bytes_read: AtomicU64,
    bytes_written: AtomicU64,
    retries: AtomicU64,
    hedges: AtomicU64,
    hedge_wins: AtomicU64,
    budget_waits: AtomicU64,
    budget_refusals: AtomicU64,
    readbacks: AtomicU64,
}

/// A copy of a [`Meter`]'s counters at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MeterSnapshot {
    /// Attempts sent, by [`Op::index`].
    pub requests: [u64; 5],
    /// Attempts that failed, by [`Op::index`].
    pub errors: [u64; 5],
    /// Body bytes received.
    pub bytes_read: u64,
    /// Body bytes sent.
    pub bytes_written: u64,
    /// Attempts that were retries of a failed one.
    pub retries: u64,
    /// Duplicate GETs sent because the first was slow.
    pub hedges: u64,
    /// Hedged GETs that answered first.
    pub hedge_wins: u64,
    /// Times a request waited for the budget.
    pub budget_waits: u64,
    /// Requests the budget refused.
    pub budget_refusals: u64,
    /// Ambiguous conditional writes resolved by reading the object back.
    pub readbacks: u64,
}

impl MeterSnapshot {
    /// Attempts of one kind.
    pub fn count(&self, op: Op) -> u64 {
        self.requests[op.index()]
    }

    /// Attempts S3 prices as PUTs (PUT and LIST).
    pub fn class_a(&self) -> u64 {
        Op::ALL
            .iter()
            .filter(|op| op.priced_as_put())
            .map(|op| self.count(*op))
            .sum()
    }

    /// Attempts S3 prices as GETs (GET and HEAD).
    pub fn class_b(&self) -> u64 {
        self.count(Op::Get) + self.count(Op::Head)
    }

    /// The counters accrued since `earlier`.
    pub fn since(&self, earlier: &MeterSnapshot) -> MeterSnapshot {
        let sub = |a: [u64; 5], b: [u64; 5]| std::array::from_fn(|i| a[i] - b[i]);
        MeterSnapshot {
            requests: sub(self.requests, earlier.requests),
            errors: sub(self.errors, earlier.errors),
            bytes_read: self.bytes_read - earlier.bytes_read,
            bytes_written: self.bytes_written - earlier.bytes_written,
            retries: self.retries - earlier.retries,
            hedges: self.hedges - earlier.hedges,
            hedge_wins: self.hedge_wins - earlier.hedge_wins,
            budget_waits: self.budget_waits - earlier.budget_waits,
            budget_refusals: self.budget_refusals - earlier.budget_refusals,
            readbacks: self.readbacks - earlier.readbacks,
        }
    }
}

fn bump(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Ordering::Relaxed);
}

impl Meter {
    pub(crate) fn request(&self, op: Op) {
        bump(&self.requests[op.index()], 1);
    }
    pub(crate) fn error(&self, op: Op) {
        bump(&self.errors[op.index()], 1);
    }
    pub(crate) fn read(&self, n: usize) {
        bump(&self.bytes_read, n as u64);
    }
    pub(crate) fn written(&self, n: usize) {
        bump(&self.bytes_written, n as u64);
    }
    pub(crate) fn retry(&self) {
        bump(&self.retries, 1);
    }
    pub(crate) fn hedge(&self) {
        bump(&self.hedges, 1);
    }
    pub(crate) fn hedge_win(&self) {
        bump(&self.hedge_wins, 1);
    }
    pub(crate) fn budget_wait(&self) {
        bump(&self.budget_waits, 1);
    }
    pub(crate) fn budget_refusal(&self) {
        bump(&self.budget_refusals, 1);
    }
    pub(crate) fn readback(&self) {
        bump(&self.readbacks, 1);
    }

    /// The counters now.
    pub fn snapshot(&self) -> MeterSnapshot {
        let load = |c: &AtomicU64| c.load(Ordering::Relaxed);
        MeterSnapshot {
            requests: std::array::from_fn(|i| load(&self.requests[i])),
            errors: std::array::from_fn(|i| load(&self.errors[i])),
            bytes_read: load(&self.bytes_read),
            bytes_written: load(&self.bytes_written),
            retries: load(&self.retries),
            hedges: load(&self.hedges),
            hedge_wins: load(&self.hedge_wins),
            budget_waits: load(&self.budget_waits),
            budget_refusals: load(&self.budget_refusals),
            readbacks: load(&self.readbacks),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_subtract_and_classify() {
        let m = Meter::default();
        let zero = m.snapshot();
        for op in Op::ALL {
            m.request(op);
        }
        m.request(Op::Get);
        m.error(Op::Put);
        m.read(10);
        m.written(4);
        m.retry();
        m.hedge();
        m.hedge_win();
        m.budget_wait();
        m.budget_refusal();
        m.readback();
        let d = m.snapshot().since(&zero);
        assert_eq!((d.count(Op::Get), d.class_a(), d.class_b()), (2, 2, 3));
        assert_eq!(d.errors[Op::Put.index()], 1);
        assert_eq!(
            (
                d.bytes_read,
                d.bytes_written,
                d.retries,
                d.hedges,
                d.hedge_wins
            ),
            (10, 4, 1, 1, 1)
        );
        assert_eq!((d.budget_waits, d.budget_refusals, d.readbacks), (1, 1, 1));
    }
}
