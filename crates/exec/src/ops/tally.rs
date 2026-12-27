//! How many rows the pieces of a query gave: the planner's counts of what filters and joins keep.
//!
//! A plan names its [`Piece`]s by the scans that are below them. Each run adds up what the operators of
//! these gave, on whatever thread they ran, and tells it to [`Settings::learns`](super::Settings::learns)
//! once its last row was asked for. It takes an addition a batch and no clock; [`Watch`](super::Watch) is for
//! people, and slow.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use super::cut::Cut;
use super::wanted::Lacked;
use super::{BoxedOp, Context, Known, Operator, Part, Told, Wanted};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::plan::{JoinKind, PhysicalPlan, SortKey};
use crate::types::Schema;

/// A piece of a plan whose rows are counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The scans below it, a bit for each: [`TableRef::scan`](crate::plan::TableRef::scan) less one.
    pub scans: u64,
    /// Whether it is one side of a join, and not a join of such sides.
    pub leaf: bool,
}

/// What a piece did in one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gave {
    /// The rows it gave.
    pub rows: u64,
    /// Those that it read to give them, if it is a scan.
    pub read: Option<u64>,
    /// Whether the scan finds its rows by an index: each is looked up.
    pub looks_up: bool,
    /// Whether a join asked it for the rows of some keys only.
    pub by_key: bool,
    /// Whether these are all of its rows: it was read to its end, and nobody said that some are not wanted.
    pub whole: bool,
}

/// Who is told what the pieces of a query gave, in their order, once a run came to its end; nothing of those that
/// did not run.
pub trait Learns: Send + Sync {
    /// The run ended.
    fn ended(&self, gave: &[Option<Gave>]);
}

#[derive(Debug, Default)]
struct Count {
    rows: AtomicU64,
    dropped: AtomicU64,
    /// The parts that it was cut into and those that ended.
    due: AtomicU32,
    ends: AtomicU32,
    by_key: AtomicBool,
    /// Some of its rows were not asked for.
    less: AtomicBool,
    scan: AtomicBool,
    looks_up: AtomicBool,
}

/// The nodes that are pieces, by address: whoever builds them holds the plan.
pub(super) type Nodes = Arc<[(usize, u32)]>;

/// The counts of one run.
pub(crate) struct Tally {
    nodes: Nodes,
    counts: Arc<[Count]>,
}

fn address(plan: &PhysicalPlan) -> usize {
    std::ptr::from_ref(plan) as usize
}

/// Finds `pieces` in `plan`, adds their nodes to `out`, and returns the scans below it.
pub(super) fn find(plan: &PhysicalPlan, pieces: &[Piece], out: &mut Vec<(usize, u32)>) -> u64 {
    use PhysicalPlan as P;
    let own = match plan {
        P::SeqScan { table, .. }
        | P::IndexScan { table, .. }
        | P::IndexProbe { table, .. }
        | P::PkGet { table, .. } => match table.scan {
            n @ 1..=64 => 1 << (n - 1),
            _ => 0,
        },
        _ => 0,
    };
    let below: Vec<_> = { plan.children().into_iter() }
        .map(|p| (p, find(p, pieces, out)))
        .collect();
    let scans = below.iter().fold(own, |all, (_, scans)| all | scans);
    if let P::HashJoin { kind, .. } | P::NestedLoopJoin { kind, .. } = plan
        && *kind == JoinKind::Inner
    {
        let mut add = |p: &P, piece: Piece| {
            let at = pieces.iter().position(|c| *c == piece);
            out.extend(at.map(|at| (address(p), at as u32)));
        };
        for (p, scans) in below {
            add(p, Piece { scans, leaf: true });
        }
        add(plan, Piece { scans, leaf: false });
    }
    scans
}

/// The pieces that `plan` is: a join may be one side of another too.
pub(super) fn places(nodes: &[(usize, u32)], plan: &PhysicalPlan) -> impl Iterator<Item = usize> {
    let at = address(plan);
    nodes
        .iter()
        .filter(move |n| n.0 == at)
        .map(|n| n.1 as usize)
}

impl Tally {
    pub(super) fn new(nodes: &Nodes, pieces: usize) -> Tally {
        Tally {
            nodes: Arc::clone(nodes),
            counts: (0..pieces).map(|_| Count::default()).collect(),
        }
    }

    /// `op`, which `plan` was built into, counted if it is a piece.
    pub(super) fn over(&self, plan: &PhysicalPlan, op: BoxedOp) -> BoxedOp {
        places(&self.nodes, plan).fold(op, |op, piece| self.one(plan, piece, op))
    }

    fn one(&self, plan: &PhysicalPlan, piece: usize, op: BoxedOp) -> BoxedOp {
        let count = &self.counts[piece];
        use PhysicalPlan as P;
        let looks_up = matches!(
            plan,
            P::IndexScan { .. } | P::IndexProbe { .. } | P::PkGet { .. }
        );
        let scans = looks_up || matches!(plan, P::SeqScan { .. } | P::Keyed { .. });
        count.scan.store(scans, Relaxed);
        count.looks_up.store(looks_up, Relaxed);
        count.due.fetch_add(1, Relaxed);
        Box::new(Counted {
            op,
            counts: Arc::clone(&self.counts),
            piece,
            open: true,
            given: 0,
            told: (0, 0),
            before: 0,
        })
    }

    pub(super) fn gave(&self) -> Vec<Option<Gave>> {
        let one = |c: &Count| {
            let due = c.due.load(Relaxed);
            let rows = c.rows.load(Relaxed);
            (due > 0).then(|| Gave {
                rows,
                read: { c.scan.load(Relaxed) }.then(|| rows + c.dropped.load(Relaxed)),
                looks_up: c.looks_up.load(Relaxed),
                by_key: c.by_key.load(Relaxed),
                whole: c.ends.load(Relaxed) == due && !c.less.load(Relaxed),
            })
        };
        self.counts.iter().map(one).collect()
    }
}

/// An operator whose rows are counted. The copies that others run count for the same piece.
struct Counted {
    op: BoxedOp,
    counts: Arc<[Count]>,
    piece: usize,
    /// Whether it is within a part, whose end it has not told.
    open: bool,
    /// The rows it gave so far; those, given and dropped, that it told of.
    given: u64,
    told: (u64, u64),
    /// The rows that it had dropped when it was last asked for some keys.
    before: u64,
}

impl Counted {
    fn count(&self) -> &Count {
        &self.counts[self.piece]
    }

    fn tell(&mut self) {
        let told = self.op.told();
        let now = (self.given, told.dropped - self.before);
        let c = self.count();
        if told.by_key {
            c.looks_up.store(true, Relaxed);
        }
        c.rows.fetch_add(now.0 - self.told.0, Relaxed);
        c.dropped.fetch_add(now.1 - self.told.1, Relaxed);
        self.told = now;
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        // What it did counts, though not as all of its rows.
        self.tell();
    }
}

impl Operator for Counted {
    fn schema(&self) -> &Arc<Schema> {
        self.op.schema()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        let more = self.op.next(cx, out)?;
        if more {
            self.given += out.rows() as u64;
        } else if std::mem::take(&mut self.open) {
            self.tell();
            self.count().ends.fetch_add(1, Relaxed);
        }
        Ok(more)
    }

    fn told(&self) -> Told {
        self.op.told()
    }

    fn rest(&mut self) {
        self.op.rest();
    }

    fn expect(&mut self, rows: usize) {
        self.op.expect(rows);
    }

    fn all(&mut self) {
        self.op.all();
    }

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        self.op.finds(columns)
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        // It begins anew: what it gave before counts for nobody.
        let c = &self.counts[self.piece];
        c.rows.fetch_sub(self.told.0, Relaxed);
        c.dropped.fetch_sub(self.told.1, Relaxed);
        if !std::mem::replace(&mut self.open, true) {
            c.ends.fetch_sub(1, Relaxed);
        }
        c.by_key.store(true, Relaxed);
        self.op.only(keys)?;
        (self.given, self.told, self.before) = (0, (0, 0), self.op.told().dropped);
        Ok(())
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        self.op.lacks(columns, keys);
    }

    fn first(&mut self, keys: &[SortKey], rows: u64) {
        self.op.first(keys, rows);
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        Some(Box::new(Counted {
            op: self.op.fork(known)?,
            counts: Arc::clone(&self.counts),
            piece: self.piece,
            open: false,
            given: 0,
            told: (0, 0),
            before: 0,
        }))
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        let parts = self.op.split()?;
        self.count().due.fetch_add(parts.len() as u32, Relaxed);
        Ok(parts)
    }

    fn feed(&mut self, part: Part) {
        self.open = true;
        self.op.feed(part);
    }

    fn again(&mut self) -> bool {
        self.count().less.store(true, Relaxed);
        self.op.again()
    }

    fn bound(&mut self, rows: u64) {
        self.op.bound(rows);
    }

    fn cut(&mut self, cut: Cut) {
        self.count().less.store(true, Relaxed);
        self.op.cut(cut);
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        self.op.fields(column, names);
    }
}

#[cfg(test)]
#[path = "tally_tests.rs"]
mod tests;
