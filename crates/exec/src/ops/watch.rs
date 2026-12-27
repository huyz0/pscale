//! What `EXPLAIN ANALYZE` tells of a run: the rows and the time of each node of its plan.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use super::cut::Cut;
use super::wanted::{Lacked, Wanted};
use super::{BoxedOp, Context, Operator};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::plan::{PhysicalPlan, Recursion, SortKey};
use crate::types::Schema;

/// Watches every node of the plans that run with it, which then run on one thread.
#[derive(Clone)]
pub struct Watch {
    /// The time in nanoseconds, from any moment on.
    clock: fn() -> u64,
    /// By a node's address: whoever asks holds the plan that ran.
    nodes: Arc<Mutex<BTreeMap<usize, Arc<Counts>>>>,
}

/// What was counted of one node.
#[derive(Debug, Default)]
struct Counts {
    loops: AtomicU64,
    rows: AtomicU64,
    dropped: AtomicU64,
    first: AtomicU64,
    total: AtomicU64,
    keys: AtomicU64,
    shut: AtomicBool,
    by_key: AtomicBool,
    by_words: AtomicBool,
    alone: AtomicBool,
    asks: [AtomicBool; 2],
}

/// What an operator tells of itself while it is watched.
#[derive(Clone, Copy, Debug, Default)]
pub struct Told {
    /// The rows that its conditions dropped so far.
    pub dropped: u64,
    /// Conditions over no column did not hold, so nothing is read.
    pub shut: bool,
    /// It finds its rows by the keys that a join asked it for ([`Operator::only`]).
    pub by_key: bool,
    /// It reads the rows that search indexes over words found, not all.
    pub by_words: bool,
    /// One of these gives all that is read of them.
    pub alone: bool,
    /// It is a join that asked its left side for keys, or its right one.
    pub asks: [bool; 2],
}

/// What a node did, in all its loops together. Its times have those of its inputs in them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// How often it began.
    pub loops: u64,
    /// The rows it gave.
    pub rows: u64,
    /// Those that its filter dropped.
    pub dropped: u64,
    /// Nanoseconds until its first rows.
    pub first: u64,
    /// Nanoseconds until its end.
    pub total: u64,
    /// Whether it found its rows by the keys that a join asked it for.
    pub by_key: bool,
    /// Whether it read the rows that search indexes over words found.
    pub by_words: bool,
    /// Whether one of these gave all that was read of them.
    pub alone: bool,
    /// The columns that those are of, a bit each for the first 64.
    pub keys: u64,
    /// Whether it asked its left side for keys, or its right one.
    pub asks: [bool; 2],
    /// Conditions over no column did not hold: it read nothing.
    pub shut: bool,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

fn address(plan: &PhysicalPlan) -> usize {
    std::ptr::from_ref(plan) as usize
}

/// The same of `r`, which is no node: one may stand at its beginning.
fn of(r: &Recursion) -> usize {
    std::ptr::from_ref(&r.work) as usize
}

impl Watch {
    /// One that has seen nothing.
    pub fn new(clock: fn() -> u64) -> Watch {
        Watch {
            clock,
            nodes: Arc::default(),
        }
    }

    /// What `plan`, a node of a plan that ran, did; nothing if it was not begun.
    pub fn seen(&self, plan: &PhysicalPlan) -> Seen {
        let nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(c) = nodes.get(&address(plan)) else {
            return Seen::default();
        };
        Seen {
            loops: c.loops.load(Relaxed),
            rows: c.rows.load(Relaxed),
            dropped: c.dropped.load(Relaxed),
            first: c.first.load(Relaxed),
            total: c.total.load(Relaxed),
            by_key: c.by_key.load(Relaxed),
            by_words: c.by_words.load(Relaxed),
            alone: c.alone.load(Relaxed),
            asks: c.asks.each_ref().map(|a| a.load(Relaxed)),
            keys: c.keys.load(Relaxed),
            shut: c.shut.load(Relaxed),
        }
    }

    /// Has `copy`, a clone of `plan`, count for it.
    pub(super) fn copied(&self, plan: &PhysicalPlan, copy: &PhysicalPlan) {
        let mut nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let counts = Arc::clone(nodes.entry(address(plan)).or_default());
        nodes.insert(address(copy), counts);
        drop(nodes);
        for (plan, copy) in plan.children().into_iter().zip(copy.children()) {
            self.copied(plan, copy);
        }
    }

    /// Takes back what was counted of `plan` and what is below it.
    pub(super) fn forget(&self, plan: &PhysicalPlan) {
        let nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = nodes.get(&address(plan)) {
            for n in [&c.loops, &c.rows, &c.dropped, &c.first, &c.total] {
                n.store(0, Relaxed);
            }
        }
        drop(nodes);
        plan.children().into_iter().for_each(|p| self.forget(p));
    }

    /// Counts `rows` more that `r` gave.
    pub(super) fn gave(&self, r: &Recursion, rows: usize) {
        let mut nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let counts = nodes.entry(of(r)).or_default();
        counts.rows.fetch_add(rows as u64, Relaxed);
    }

    /// What `r` did: its time is that of its start and its steps.
    pub fn recursion(&self, r: &Recursion) -> Seen {
        let (start, step) = (self.seen(&r.start), self.seen(&r.step));
        let nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        Seen {
            rows: nodes.get(&of(r)).map_or(0, |c| c.rows.load(Relaxed)),
            total: start.total + step.total,
            dropped: 0,
            ..start
        }
    }

    /// `op`, which `plan` was built into, watched.
    pub(super) fn over(&self, plan: &PhysicalPlan, op: BoxedOp) -> BoxedOp {
        let mut nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let counts = Arc::clone(nodes.entry(address(plan)).or_default());
        Box::new(Watched {
            op,
            counts,
            clock: self.clock,
            begun: false,
            gave: false,
            rows: 0,
            dropped: 0,
            given_up: 0,
        })
    }
}

struct Watched {
    op: BoxedOp,
    counts: Arc<Counts>,
    clock: fn() -> u64,
    /// In this loop: whether it was asked for rows, and whether it gave any.
    begun: bool,
    gave: bool,
    /// The rows it gave and those it dropped, of those that it is asked for now.
    rows: u64,
    dropped: u64,
    /// Dropped before it was asked for others.
    given_up: u64,
}

impl Operator for Watched {
    fn schema(&self) -> &Arc<Schema> {
        self.op.schema()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        let c = &self.counts;
        if !std::mem::replace(&mut self.begun, true) {
            c.loops.fetch_add(1, Relaxed);
        }
        let from = (self.clock)();
        let more = self.op.next(cx, out);
        let took = (self.clock)().saturating_sub(from);
        c.total.fetch_add(took, Relaxed);
        if !self.gave {
            c.first.fetch_add(took, Relaxed);
        }
        let rows = match more {
            Ok(true) => out.rows(),
            _ => 0,
        };
        self.gave |= rows > 0;
        c.rows.fetch_add(rows as u64, Relaxed);
        self.rows += rows as u64;
        let told = self.op.told();
        let dropped = told.dropped - self.given_up;
        c.dropped.fetch_add(dropped - self.dropped, Relaxed);
        self.dropped = dropped;
        c.shut.store(told.shut, Relaxed);
        c.by_key.store(told.by_key, Relaxed);
        c.by_words.store(told.by_words, Relaxed);
        c.alone.store(told.alone, Relaxed);
        for (to, asks) in c.asks.iter().zip(told.asks) {
            to.store(asks, Relaxed);
        }
        more
    }

    fn told(&self) -> Told {
        // What stands above has the rest from its own node.
        Told {
            by_key: self.op.told().by_key,
            ..Told::default()
        }
    }

    fn rest(&mut self) {
        self.op.rest();
    }

    fn expect(&mut self, rows: usize) {
        self.op.expect(rows);
    }

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        self.op.finds(columns)
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        // It goes on with those: that is no other loop, and what it read before counts for nobody.
        let c = &self.counts;
        c.rows.fetch_sub(std::mem::take(&mut self.rows), Relaxed);
        let dropped = std::mem::take(&mut self.dropped);
        c.dropped.fetch_sub(dropped, Relaxed);
        self.given_up += dropped;
        let bits = keys.columns.iter().flatten().filter(|c| **c < 64);
        let bits = bits.fold(0, |all, c| all | 1 << c);
        c.keys.store(bits, Relaxed);
        self.op.only(keys)
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        self.op.lacks(columns, keys);
    }

    fn first(&mut self, keys: &[SortKey], rows: u64) {
        self.op.first(keys, rows);
    }

    fn again(&mut self) -> bool {
        let again = self.op.again();
        (self.begun, self.gave, self.rows, self.dropped) = (false, false, 0, 0);
        self.given_up = self.op.told().dropped;
        again
    }

    fn bound(&mut self, rows: u64) {
        self.op.bound(rows);
    }

    fn cut(&mut self, cut: Cut) {
        self.op.cut(cut);
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        self.op.fields(column, names);
    }
}
