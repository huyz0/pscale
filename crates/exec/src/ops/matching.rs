//! The rows that indexes over words find, in place of all. The conditions on them are the plan's, the
//! words among them, so all that the indexes decide is which rows are looked at.

use std::sync::Arc;

use super::crew::Shared;
use super::few::{FEW, Few, First, Kept, table};
use super::source::{Matched, Sought};
use super::{Again, BoxedOp, Context, Eyes, Operator, Told, Wanted, Watch, build_shared};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::plan::{Match, PhysicalPlan};
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Schema};

/// [`PhysicalPlan::Matching`].
pub struct Matching {
    all: Arc<Again>,
    path: Option<Arc<Again>>,
    exact: Option<Arc<Again>>,
    bounded: bool,
    any: Vec<Match>,
    budget: MemoryBudget,
    shared: Option<Arc<Shared>>,
    watch: Option<Watch>,
    /// What the reader said of the rows it wants, and what of them.
    bound: Option<u64>,
    expected: Option<usize>,
    fields: Vec<(usize, Vec<Expr>)>,
    /// The plan that gives the rows, once begun, and what it gave already.
    op: Option<BoxedOp>,
    given: Kept,
    /// Whether it has no more.
    ended: bool,
    /// Whether the rows are those that the indexes over words found.
    by_words: bool,
    /// Whether one of these gives what is read of them.
    alone: bool,
}

impl Matching {
    pub(crate) fn new(
        (all, path, exact): (Arc<Again>, Option<Arc<Again>>, Option<Arc<Again>>),
        bounded: bool,
        any: Vec<Match>,
        budget: &MemoryBudget,
        (shared, watch): (Option<&Arc<Shared>>, Option<&Watch>),
    ) -> Matching {
        Matching {
            all,
            path,
            exact,
            bounded,
            any,
            budget: budget.clone(),
            shared: shared.cloned(),
            watch: watch.cloned(),
            bound: None,
            expected: None,
            fields: Vec::new(),
            op: None,
            given: Kept::new(budget),
            ended: false,
            by_words: false,
            alone: false,
        }
    }

    fn build(&self, of: &Again, shared: Option<&Arc<Shared>>) -> Result<BoxedOp> {
        let eyes = Eyes {
            watch: self.watch.as_ref(),
            tally: None,
        };
        let mut op = build_shared(&of.plan, &of.node, &self.budget, (shared, eyes))?;
        if let Some(rows) = self.bound {
            op.bound(rows);
        }
        if let Some(rows) = self.expected {
            op.expect(rows);
        }
        for (column, names) in &self.fields {
            op.fields(*column, names.clone());
        }
        Ok(op)
    }

    /// The plan over what another index finds, if that is little.
    fn few(&mut self, cx: &Context<'_>) -> Result<Option<BoxedOp>> {
        let Some(path) = self.path.clone().filter(|_| self.bounded) else {
            return Ok(None);
        };
        let first = First::new(cx.source);
        let mut op = self.build(&path, None)?;
        let cx = Context {
            source: &first,
            ..*cx
        };
        // The index is asked before the first batch, and then how many rows it finds.
        let some = self.given.keep(&mut op, &cx)?;
        if first.had_more() {
            self.given.clear()?;
            if let Some(watch) = &self.watch {
                watch.forget(&path.plan);
            }
            return Ok(None);
        }
        self.ended = some.is_none();
        Ok(Some(op))
    }

    /// The plan over what the indexes over words find; none if they do not serve or `path` is better.
    fn found(&mut self, cx: &Context<'_>) -> Result<Option<BoxedOp>> {
        let all = Arc::clone(&self.all);
        let (Some(table), Some(any)) = (table(&all.plan), self.asked(&cx.env)) else {
            return Ok(None);
        };
        // What is read of rows that are found exactly.
        let reads = self.exact.as_ref().and_then(|p| reads(&p.plan));
        let Some(found) = cx.source.matching(table, &any, reads.as_deref())? else {
            return Ok(None);
        };
        if self.path.is_some() && !self.bounded && is_soon_full(&all.plan, &found, &cx.env) {
            return Ok(None);
        }
        let few = Few::new(cx.source, found.rows);
        let of = self.exact.as_ref().filter(|_| found.exact);
        let mut op = self.build(of.unwrap_or(&all), None)?;
        let cx = Context {
            source: &few,
            ..*cx
        };
        // The scan takes the rows before the first batch.
        self.ended = self.given.keep(&mut op, &cx)?.is_none();
        (self.by_words, self.alone) = (true, found.alone);
        Ok(Some(op))
    }

    /// What the indexes are asked for. None if a value in it cannot be made: that is an error only once there
    /// is a row.
    fn asked(&self, env: &Env<'_>) -> Option<Vec<Sought<'_>>> {
        let mut any = Vec::with_capacity(self.any.len());
        for m in &self.any {
            let queries = m.queries.iter().map(|q| eval_row(q, &[], env));
            let queries: Vec<Datum> = queries.collect::<Result<_>>().ok()?;
            // Null finds nothing.
            if !queries.contains(&Datum::Null) {
                let beside = m.beside.iter().map(|b| b.known(env));
                any.push(Sought {
                    index: &m.index,
                    queries,
                    beside: beside.collect::<Result<_>>().ok()?,
                });
            }
        }
        Some(any)
    }
}

/// The columns that the scan below `plan` reads of its table, a flag each.
pub fn reads(plan: &PhysicalPlan) -> Option<Vec<bool>> {
    let PhysicalPlan::SeqScan {
        table,
        projection,
        filter,
    } = plan
    else {
        return plan.children().first().and_then(|p| reads(p));
    };
    let mut wanted = vec![false; table.columns.len()];
    projection.iter().for_each(|&c| wanted[c] = true);
    let mut read = |x: &Expr| {
        if let Expr::Column(c) = x {
            wanted[*c] = true;
        }
    };
    filter.iter().for_each(|f| f.visit(&mut read));
    Some(wanted)
}

/// Whether `plan` wants so few rows that a walk through all rows in the order it wants them, of which as
/// many are found as `found` says, looks at fewer than were found.
fn is_soon_full(plan: &PhysicalPlan, found: &Matched, env: &Env<'_>) -> bool {
    let PhysicalPlan::Limit { limit, offset, .. } = plan else {
        return false;
    };
    let number = |e: &Option<Expr>| match e.as_ref().map(|e| eval_row(e, &[], env)) {
        Some(Ok(Datum::Int8(n))) => u128::try_from(n).ok(),
        _ => None,
    };
    let Some(limit) = number(limit) else {
        return false;
    };
    let wanted = limit + number(offset).unwrap_or(0);
    let count = found.count as u128;
    count > FEW as u128 && wanted.saturating_mul(found.of as u128) < count * count
}

impl Operator for Matching {
    fn schema(&self) -> &Arc<Schema> {
        &self.all.node.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.op.is_none() {
            let some = match self.few(cx)? {
                None => self.found(cx)?,
                few => few,
            };
            let every = self.path.as_ref().unwrap_or(&self.all);
            self.op = Some(match some {
                Some(op) => op,
                None => self.build(every, self.shared.as_ref())?,
            });
        }
        if self.given.give(out)? {
            return Ok(true);
        }
        let op = self.op.as_mut().filter(|_| !self.ended);
        op.map_or(Ok(false), |op| op.next(cx, out))
    }

    /// By the join's keys the table is read as without the indexes over words.
    fn finds(&self, columns: &[Option<usize>]) -> bool {
        self.build(&self.all, None)
            .is_ok_and(|op| op.finds(columns))
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        // What it began for all rows counts for nobody.
        if let Some(watch) = self.watch.as_ref().filter(|_| self.op.is_some()) {
            let begun = [Some(&self.all), self.path.as_ref(), self.exact.as_ref()];
            begun
                .into_iter()
                .flatten()
                .for_each(|p| watch.forget(&p.plan));
        }
        let mut op = self.build(&self.all, None)?;
        op.only(keys)?;
        self.given.clear()?;
        (self.op, self.ended) = (Some(op), false);
        (self.by_words, self.alone) = (false, false);
        Ok(())
    }

    fn rest(&mut self) {
        if let Some(op) = &mut self.op {
            op.rest();
        }
    }

    fn expect(&mut self, rows: usize) {
        self.expected = Some(rows);
    }

    fn bound(&mut self, rows: u64) {
        self.bound = Some(rows);
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        self.fields.push((column, names));
    }

    fn told(&self) -> Told {
        Told {
            by_words: self.by_words,
            alone: self.alone,
            ..self.op.as_ref().map(|op| op.told()).unwrap_or_default()
        }
    }
}
