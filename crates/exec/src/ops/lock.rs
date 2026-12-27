//! `FOR UPDATE` and the like: Postgres's `LockRows`. It stands below the `LIMIT`, and locks no more
//! rows than that asks for.

use std::sync::Arc;

use super::checked::Again;
use super::common::copy;
use super::{BoxedOp, Building, Context, Eyes, Found, Operator, ToLock};
use crate::batch::{BATCH_ROWS, Batch, Column, Sel};
use crate::error::Result;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{Leaf, PhysicalPlan, RowLock, TableRef};
use crate::row::decode_into;
use crate::types::Schema;

/// Once a batch with changed rows takes so many bytes it is given: long ones are not held together.
const ENOUGH: usize = 256 << 10;

/// So many rows are tried at first where fewer are wanted.
const FEW: usize = 16;

/// The rows of its input whose rows of tables it locks.
pub struct LockRows {
    input: BoxedOp,
    locks: Vec<RowLock>,
    looks: LooksAgain,
    /// The input's rows, of which those from `at` on are not locked yet.
    batch: Batch,
    at: usize,
    /// How many rows will be asked for still.
    left: u64,
    /// How many are tried together at the least.
    most: usize,
    /// How many are locked together: one, for a reader that may stop at any of them.
    few: usize,
    /// The rows at hand, by their places in the batch.
    rows: Vec<u32>,
    /// Those of them that changed, in order, if they are not all given yet.
    changed: Vec<Changed>,
    /// How many of the rows at hand and of the changed ones are given.
    given: (usize, usize),
    /// What the last rows given take, if some had changed.
    held: Reservation,
}

/// A row that changed before it was locked: its place among the rows at hand, whose lock that was,
/// and the key it has now.
type Changed = (usize, usize, Vec<u8>);

impl LockRows {
    /// `node` over `input`; `plan` looks at a row again.
    pub(super) fn new(
        node: &PhysicalPlan,
        input: BoxedOp,
        plan: &Arc<Again>,
        budget: &MemoryBudget,
    ) -> LockRows {
        let PhysicalPlan::LockRows { locks, again, .. } = node else {
            unreachable!("the node is one that locks rows");
        };
        LockRows {
            input,
            locks: locks.clone(),
            looks: LooksAgain {
                leaves: again.leaves.clone(),
                works: again.leaves.iter().map(|l| l.work).collect(),
                plan: Arc::clone(plan),
                op: None,
                row: Vec::new(),
                budget: budget.clone(),
                batch: Batch::empty(),
            },
            batch: Batch::empty(),
            at: 0,
            left: u64::MAX,
            most: FEW,
            few: usize::MAX,
            rows: Vec::new(),
            changed: Vec::new(),
            given: (0, 0),
            held: budget.reservation(),
        }
    }

    /// Locks the next rows of the batch, and leaves in `rows` those that it locked, all or as many as
    /// are wanted.
    fn lock(&mut self, cx: &Context<'_>) -> Result<()> {
        let changed = &mut self.changed;
        changed.clear();
        self.given = (0, 0);
        self.rows.clear();
        let mut want = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(self.few);
        // Some more than are wanted, since others may have them, and ever more while they do.
        let some = want.saturating_mul(2).max(self.most);
        let end = self.batch.rows().min(self.at.saturating_add(some));
        match self.batch.live() {
            Sel::All(_) => self.rows.extend(self.at as u32..end as u32),
            Sel::Some(rows) => self.rows.extend_from_slice(&rows[self.at..end]),
        }
        for (n, lock) in self.locks.iter().enumerate() {
            let of = ToLock {
                lock,
                columns: &self.batch.columns,
                rows: &self.rows,
            };
            let found = cx.source.lock(of, want)?;
            if n == 0 {
                self.at += found.len();
                self.rows.truncate(found.len());
            }
            // What the next lock is for are the rows that this one has.
            want = usize::MAX;
            if found.contains(&Found::Gone) {
                // Where each of the others goes.
                let mut kept = 0;
                let places: Vec<Option<usize>> = (found.iter())
                    .map(|f| {
                        let place = (*f != Found::Gone).then_some(kept);
                        kept += usize::from(place.is_some());
                        place
                    })
                    .collect();
                for (i, to) in places.iter().enumerate() {
                    if let Some(to) = to {
                        self.rows[*to] = self.rows[i];
                    }
                }
                self.rows.truncate(kept);
                changed.retain_mut(|(at, ..)| {
                    let to = places[*at];
                    *at = to.unwrap_or(0);
                    to.is_some()
                });
            }
            let locked = found.into_iter().filter(|f| *f != Found::Gone);
            for (at, f) in locked.enumerate() {
                if let Found::Changed(key) = f {
                    changed.push((at, n, key));
                }
            }
        }
        self.most = match self.rows.is_empty() {
            true => (self.most * 4).min(BATCH_ROWS),
            false => FEW,
        };
        changed.sort_by_key(|(at, ..)| *at);
        Ok(())
    }

    /// Fills `out` with the rows at hand, the changed ones as they are now: the next of them, if those
    /// are long.
    fn give(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<()> {
        if self.changed.is_empty() {
            let rows = std::mem::take(&mut self.rows);
            let all = self.at == self.batch.rows();
            let live = self.batch.sel.replace(rows);
            if all {
                std::mem::swap(out, &mut self.batch);
                empty(&mut self.batch);
                self.at = 0;
                self.rows = live.unwrap_or_default();
                return Ok(());
            }
            copy(&self.batch, out)?;
            self.rows = std::mem::replace(&mut self.batch.sel, live).unwrap_or_default();
            return Ok(());
        }
        let fields = self.input.schema();
        let columns = fields
            .iter()
            .map(|f| Column::with_capacity(f.ty, self.rows.len()));
        *out = Batch::empty();
        out.columns = columns.collect::<Result<_>>()?;
        let (mut from, mut of) = self.given;
        let held = &mut self.held;
        for one in self.changed[of..].chunk_by(|a, b| a.0 == b.0) {
            if held.bytes() >= ENOUGH {
                self.given = (from, of);
                return Ok(());
            }
            let at = one[0].0;
            put(out, &self.batch, &self.rows[from..at], held)?;
            (from, of) = (at + 1, of + one.len());
            if let Some(b) =
                self.looks
                    .look(cx, (&self.batch, self.rows[at]), (&self.locks, one))?
            {
                put(out, b, &[b.sel.as_ref().map_or(0, |s| s[0])], held)?;
            }
        }
        put(out, &self.batch, &self.rows[from..], held)?;
        self.changed.clear();
        Ok(())
    }
}

/// Adds `rows` of `b` to `out`, and to `held` what that takes beyond the room there is.
fn put(out: &mut Batch, b: &Batch, rows: &[u32], held: &mut Reservation) -> Result<()> {
    for (to, c) in out.columns.iter_mut().zip(&b.columns) {
        to.reserve_for(c, Sel::Some(rows), |more| held.grow(more))?;
        to.extend_from(c, Sel::Some(rows))?;
    }
    out.len += rows.len();
    Ok(())
}

impl Operator for LockRows {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        self.held.resize(0)?;
        if self.left == 0 {
            return Ok(false);
        }
        if self.changed.is_empty() {
            if self.at == self.batch.rows() {
                self.at = 0;
                if !self.input.next(cx, &mut self.batch)? {
                    empty(&mut self.batch);
                    return Ok(false);
                }
            }
            self.lock(cx)?;
        }
        self.give(cx, out)?;
        self.left -= self.left.min(out.rows() as u64);
        Ok(true)
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn expect(&mut self, rows: usize) {
        if self.left == u64::MAX {
            self.few = 1;
        }
        self.input.expect(rows);
    }

    fn bound(&mut self, rows: u64) {
        (self.left, self.few) = (rows, usize::MAX);
    }
}

/// Leaves `b` without rows, with its buffers.
fn empty(b: &mut Batch) {
    (b.len, b.sel) = (0, None);
}

/// The query over one row of each of its tables.
struct LooksAgain {
    leaves: Vec<Leaf>,
    works: Vec<usize>,
    plan: Arc<Again>,
    op: Option<BoxedOp>,
    /// A row as it is stored.
    row: Vec<u8>,
    budget: MemoryBudget,
    batch: Batch,
}

impl LooksAgain {
    /// Row `i` of `from`, with the rows of tables that `changed` as they are now; none if it is not of
    /// the query's any more.
    fn look(
        &mut self,
        cx: &Context<'_>,
        (from, i): (&Batch, u32),
        (locks, changed): (&[RowLock], &[Changed]),
    ) -> Result<Option<&Batch>> {
        for (n, leaf) in self.leaves.iter().enumerate() {
            let now = changed.iter().rfind(|(_, l, _)| locks[*l].leaf == n);
            let rows = match now {
                Some((_, l, key)) => {
                    if !cx.source.locked(&locks[*l], key, &mut self.row)? {
                        return Ok(None);
                    }
                    stored(&locks[*l].table, leaf, &self.row)?
                }
                None => {
                    let found = leaf
                        .found
                        .is_none_or(|c| from.columns[c].is_valid(i as usize));
                    let rows = if found { &[i][..] } else { &[] };
                    let columns = leaf.columns.iter().map(|&c| from.columns[c].gather(rows));
                    let mut one = Batch::empty();
                    one.columns = columns.collect();
                    one.len = rows.len();
                    one
                }
            };
            cx.env.init.put(leaf.work, rows)?;
        }
        self.op.take_if(|op| !op.again());
        let op = match &mut self.op {
            Some(op) => op,
            op => {
                let with = Building {
                    budget: &self.budget,
                    shared: None,
                    step: &self.works,
                    // The plan that is shown has no part in it.
                    eyes: Eyes::default(),
                };
                op.insert(with.whole(&self.plan.plan, &self.plan.node)?)
            }
        };
        while op.next(cx, &mut self.batch)? {
            if self.batch.rows() > 0 {
                return Ok(Some(&self.batch));
            }
        }
        Ok(None)
    }
}

/// `row` of `table` as what `leaf` reads of it.
fn stored(table: &TableRef, leaf: &Leaf, row: &[u8]) -> Result<Batch> {
    let columns = table.columns.iter().enumerate().map(|(i, f)| {
        let read = leaf.stored.contains(&i);
        Column::with_capacity(f.ty, usize::from(read))
    });
    let mut columns = columns.collect::<Result<Vec<_>>>()?;
    let wanted: Vec<bool> = (0..columns.len())
        .map(|i| leaf.stored.contains(&i))
        .collect();
    decode_into(row, &table.columns, &wanted, &mut columns)?;
    let mut one = Batch::empty();
    one.columns = leaf.stored.iter().map(|&c| columns[c].clone()).collect();
    one.len = 1;
    Ok(one)
}
