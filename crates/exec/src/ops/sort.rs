//! `ORDER BY`: every input row kept (against the memory budget), then a
//! stable sort of row numbers under Postgres's comparator, then the rows
//! handed out in order. With a bound (`LIMIT` over `ORDER BY`), only the
//! first `bound` rows are kept as input arrives, as Postgres's bounded
//! sort does.

use std::sync::Arc;

use std::borrow::Cow;
use std::cmp::Ordering;

use super::crew::{Shared, Watch};
use super::fields::pass;
use super::order::{compare_at, sort_rows};
use super::ranges::{self, Rows};
use super::{BoxedOp, Context, Cut, OUT_ROWS, Operator};
use crate::batch::{Batch, Column, Sel};
use crate::error::Result;
use crate::eval::{Val, broadcast, eval};
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::SortKey;
use crate::types::Schema;

/// Bytes per kept row the sort itself uses: a `u32` in the order, a
/// `(u64, u32)` normalized key and a `u32` in the null split.
const SORT_BYTES_PER_ROW: usize = 4 + 16 + 4;

/// The sort operator.
pub struct Sort {
    input: BoxedOp,
    keys: Arc<[SortKey]>,
    bound: Option<u64>,
    schema: Arc<Schema>,
    shared: Option<Arc<Shared>>,
    watch: Watch,
    reservation: Reservation,
    /// The sort's own arrays.
    work: Reservation,
    /// Kept rows: the input's columns, then one column per key that is
    /// not a plain input column.
    rows: Vec<Column>,
    /// Per key, its column in `rows`.
    key_at: Arc<[usize]>,
    kept: usize,
    order: Vec<u32>,
    scratch: Vec<(u64, u32)>,
    /// With a bound, once the kept rows are sorted and cut to it: the last
    /// of them, which a new row must sort strictly before to be kept.
    threshold: Option<usize>,
    candidates: Vec<u32>,
    sorted: bool,
    at: usize,
    /// In a recursion, whether each step gives it the same rows.
    repeats: bool,
}

impl Sort {
    /// Sorts `input` by `keys`.
    pub fn new(input: BoxedOp, keys: Vec<SortKey>, budget: &MemoryBudget) -> Sort {
        let schema = Arc::clone(input.schema());
        let mut computed = schema.len();
        let key_at = keys
            .iter()
            .map(|k| match k.expr {
                Expr::Column(i) => i,
                _ => {
                    computed += 1;
                    computed - 1
                }
            })
            .collect();
        Sort {
            input,
            keys: keys.into(),
            bound: None,
            schema,
            shared: None,
            watch: Watch::default(),
            reservation: budget.reservation(),
            work: budget.reservation(),
            rows: Vec::new(),
            key_at,
            kept: 0,
            order: Vec::new(),
            scratch: Vec::new(),
            threshold: None,
            candidates: Vec::new(),
            sorted: false,
            at: 0,
            repeats: false,
        }
    }

    /// Says that each step of a recursion gives it the same rows, if `repeats`.
    pub(crate) fn repeating(mut self, repeats: bool) -> Sort {
        self.repeats = repeats;
        self
    }

    /// Lets other threads help with a long one that keeps every row.
    pub(crate) fn with_helpers(mut self, shared: Option<&Arc<Shared>>) -> Sort {
        self.shared = shared.cloned();
        self
    }

    fn absorb(&mut self, cx: &Context<'_>) -> Result<()> {
        let mut b = Batch::empty();
        if self.bound == Some(0) {
            return Ok(());
        }
        if let Some(rows) = self.bound {
            self.input.first(&self.keys, rows);
        }
        while self.input.next(cx, &mut b)? {
            if let Some(s) = &self.shared {
                self.watch.calm(&s.helpers);
            }
            let sel = b.live();
            let n = self.schema.len();
            // The key columns of this batch: borrowed for plain columns.
            let mut computed: Vec<Cow<'_, Column>> = Vec::new();
            for k in &*self.keys {
                if !matches!(k.expr, Expr::Column(_)) {
                    computed.push(match eval(&k.expr, &b, sel, &cx.env)? {
                        Val::Col(c) => c,
                        Val::Const(d, ty) => {
                            Cow::Owned(broadcast(&d, ty, b.len, sel, cx.env.budget)?)
                        }
                    });
                }
            }
            if self.rows.is_empty() {
                self.rows = b
                    .columns
                    .iter()
                    .chain(computed.iter().map(|c| &**c))
                    .map(|c| Column::with_capacity(c.ty, 0))
                    .collect::<Result<_>>()?;
            }
            let src = |j: usize| -> &Column {
                if j < n {
                    &b.columns[j]
                } else {
                    &computed[j - n]
                }
            };
            let take = match self.threshold {
                None => sel,
                Some(t) => {
                    // Only rows before the cut-off can enter the first
                    // `bound`; a tie sorts after it (the sort is stable).
                    self.candidates.clear();
                    let rows = &self.rows;
                    let keys = &self.keys;
                    let key_at = &*self.key_at;
                    sel.for_each(|i| {
                        let mut o = Ordering::Equal;
                        for (k, &j) in keys.iter().zip(key_at) {
                            o = compare_at(src(j), i, &rows[j], t, k);
                            if o != Ordering::Equal {
                                break;
                            }
                        }
                        if o == Ordering::Less {
                            self.candidates.push(i as u32);
                        }
                    });
                    Sel::Some(&self.candidates)
                }
            };
            for (j, dst) in self.rows.iter_mut().enumerate() {
                // Charged before the buffers grow, so a sort past its
                // budget fails before taking the memory.
                let r = &mut self.reservation;
                dst.reserve_for(src(j), take, |bytes| r.grow(bytes))?;
                dst.extend_from(src(j), take)?;
            }
            self.kept += take.len();
            self.reservation
                .resize(self.rows.iter().map(Column::heap_bytes).sum())?;
            if let Some(bound) = self.bound
                && self.kept as u64 > bound.saturating_mul(2).max(OUT_ROWS as u64)
            {
                self.sort()?;
                self.order.truncate(bound as usize);
                self.compact()?;
                self.threshold = Some(self.kept - 1);
                // Another key could fail on a row that is not wanted, and has to.
                let plain = self.keys.iter().all(|k| matches!(k.expr, Expr::Column(_)));
                if let Expr::Column(column) = self.keys[0].expr
                    && plain
                {
                    self.input.cut(Cut {
                        column,
                        key: self.keys[0].clone(),
                        last: self.rows[column].gather(&[self.kept as u32 - 1]),
                    });
                }
            }
        }
        Ok(())
    }

    /// Sorts the kept rows' numbers, stably, after reserving the sort's
    /// own arrays: the order, the normalized keys and the null split.
    fn sort(&mut self) -> Result<()> {
        self.work.resize(self.kept * SORT_BYTES_PER_ROW)?;
        let columns = self.key_at.iter().map(|&j| &self.rows[j]);
        let keys: Vec<_> = columns.zip(&*self.keys).collect();
        sort_rows(&keys, self.kept, &mut self.order, &mut self.scratch);
        Ok(())
    }

    /// The same with other threads' help; false if it is not for them.
    fn sort_helped(&mut self, cx: &Context<'_>) -> Result<bool> {
        let idle = |s: &&Arc<Shared>| s.helpers.may_come();
        let Some(shared) = self.shared.as_ref().filter(idle) else {
            return Ok(false);
        };
        if self.bound.is_some() {
            return Ok(false);
        }
        let rows = Rows {
            columns: std::mem::take(&mut self.rows),
            keys: Arc::clone(&self.keys),
            key_at: Arc::clone(&self.key_at),
            len: self.kept,
            chunk: ranges::CHUNK,
        };
        let room = |w: &mut Reservation| w.resize(rows.len * ranges::BYTES_PER_ROW).is_ok();
        if !rows.is_long() || !room(&mut self.work) {
            self.rows = rows.columns;
            return Ok(false);
        }
        let (rows, order) = ranges::sort(rows, shared, &mut self.watch, cx)?;
        self.rows = rows.columns;
        self.order = order;
        self.work.resize(self.order.len() * 4)?;
        Ok(true)
    }

    /// Keeps only the rows in `order`, in that order.
    fn compact(&mut self) -> Result<()> {
        // The copies live beside the old columns until each is replaced.
        let copies = self.rows.iter().map(|c| c.gather_bytes(&self.order)).sum();
        self.reservation.grow(copies)?;
        for c in &mut self.rows {
            *c = c.gather(&self.order);
        }
        self.kept = self.order.len();
        self.order.clear();
        self.reservation
            .resize(self.rows.iter().map(Column::heap_bytes).sum())
    }
}

impl Operator for Sort {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        let keys = self.keys.iter().map(|k| &k.expr);
        pass(&mut *self.input, keys, column, names);
    }

    fn bound(&mut self, rows: u64) {
        self.bound = Some(rows);
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn again(&mut self) -> bool {
        self.at = 0;
        // A limit may be another one now.
        if self.sorted && self.repeats && self.bound.is_none() {
            return true;
        }
        (self.bound, self.threshold) = (None, None);
        (self.sorted, self.kept) = (false, 0);
        self.rows.clear();
        (self.order, self.scratch) = (Vec::new(), Vec::new());
        self.reservation = self.reservation.none();
        self.work = self.work.none();
        self.input.again()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if !self.sorted {
            self.absorb(cx)?;
            if self.kept > 0 && !self.sort_helped(cx)? {
                self.sort()?;
                if let Some(bound) = self.bound {
                    self.order.truncate(bound.min(self.kept as u64) as usize);
                }
            }
            self.sorted = true;
        }
        if self.at >= self.order.len() {
            return Ok(false);
        }
        let end = (self.at + OUT_ROWS).min(self.order.len());
        let picks = &self.order[self.at..end];
        out.columns.clear();
        out.columns.extend(
            self.rows[..self.schema.len()]
                .iter()
                .map(|c| c.gather(picks)),
        );
        out.len = picks.len();
        out.sel = None;
        self.at = end;
        Ok(true)
    }
}
