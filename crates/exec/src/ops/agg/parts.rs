//! Aggregating parts of the input on several threads: each worker groups
//! the rows of the parts it runs, and the query's thread adds the workers'
//! groups up, in the order one thread would have found them.

use std::sync::Arc;

use super::HashAggregate;
use super::groups::{Groups, Shape};
use super::merge::merges;
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::{AggExpr, Expr};
use crate::memory::MemoryBudget;
use crate::ops::crew::{Job, Known, Task, Turn, Watch, Worker, begin};
use crate::ops::{BoxedOp, Context};
use crate::types::Schema;

/// Whether groups of parts of an input of columns `input` can be added up to
/// those of all of it, whoever computes them.
pub(in crate::ops) fn adds_up<'a>(
    group_by: impl IntoIterator<Item = &'a Expr>,
    aggs: impl IntoIterator<Item = &'a AggExpr>,
    input: &Schema,
) -> Result<bool> {
    for a in aggs {
        let arg = a.arg.as_ref().map(|e| e.ty(input)).transpose()?;
        let gathers = super::gather::gathers(a, arg.map(|t| t.kind));
        if gathers || !merges(a, arg.map(|t| t.kind)) || exprs(a).any(Expr::is_volatile) {
            return Ok(false);
        }
    }
    Ok(!group_by.into_iter().any(Expr::is_volatile))
}

fn exprs(a: &AggExpr) -> impl Iterator<Item = &Expr> {
    a.arg.iter().chain(&a.second).chain(&a.filter)
}

/// A worker's groups.
struct Own {
    groups: Groups,
    /// The parts it ran, in order, with how many groups it had before each.
    began: Vec<(u32, usize)>,
}

struct Grouping {
    shape: Arc<Shape>,
    budget: MemoryBudget,
    /// The query's bytes past which it goes on alone: each worker may hold
    /// every group, and so may their sum.
    most: usize,
}

impl Grouping {
    fn new(shape: &Arc<Shape>, budget: &MemoryBudget, known: &Known) -> Option<Grouping> {
        let keys = shape.group_by.iter();
        let fine = keys
            .chain(shape.aggs.iter().flat_map(exprs))
            .all(|e| known.allows(e));
        fine.then(|| Grouping {
            shape: Arc::clone(shape),
            budget: budget.clone(),
            most: budget.used() + budget.limit().saturating_sub(budget.used()) / 4,
        })
    }
}

impl Task for Grouping {
    type Own = Own;

    fn own(&self) -> Result<Own> {
        Ok(Own {
            groups: Groups::new(&self.shape, &self.budget)?,
            began: Vec::new(),
        })
    }

    fn take(&self, own: &mut Own, part: u32, batch: &mut Batch, cx: &Context<'_>) -> Result<()> {
        if own.began.last().is_none_or(|&(p, _)| p < part) {
            // A plain aggregate's one group is there from the start.
            let before = if self.shape.group_by.is_empty() {
                usize::from(!own.began.is_empty())
            } else {
                own.groups.len()
            };
            own.began.push((part, before));
        }
        own.groups.take(batch, cx)
    }

    fn room(&self, _: bool) -> bool {
        self.budget.used() < self.most
    }
}

impl HashAggregate {
    /// Reads the whole input into `groups`.
    pub(super) fn absorb(&mut self, cx: &Context<'_>) -> Result<()> {
        let mut watch = Watch::default();
        let mut b = Batch::empty();
        while self.input.next(cx, &mut b)? {
            self.groups.take(&b, cx)?;
            if let Some(shared) = &self.shared
                && watch.begins(&shared.helpers)
            {
                let shape = Arc::clone(&self.groups.shape);
                let task = |known: &Known| Grouping::new(&shape, &self.budget, known);
                let fresh = Groups::new(&shape, &self.budget)?;
                let groups = &mut self.groups;
                let own = || Own {
                    groups: std::mem::replace(groups, fresh),
                    began: vec![(0, 0)],
                };
                if let Some(job) = begin(&mut self.input, own, task, shared, cx)? {
                    let job = Closing(job);
                    self.together(&job.0, &mut watch, cx)?;
                    break;
                }
            }
        }
        self.groups.seal()
    }

    /// Runs `job` to its end, or, short of memory, until the parts begun are
    /// done, and the others alone.
    fn together(
        &mut self,
        job: &Arc<Job<Grouping>>,
        watch: &mut Watch,
        cx: &Context<'_>,
    ) -> Result<()> {
        let mut rest = None;
        loop {
            if !job.task.room(true) && rest.is_none() {
                rest = Some(job.recall());
            }
            match job.turn(cx, u32::MAX)? {
                Turn::Worked if rest.is_none() => job.call(watch),
                Turn::Worked => {}
                Turn::Wait => job.wait(u32::MAX),
                Turn::Over => break,
            }
        }
        let mut op = self.add_up(job.finish()?)?;
        let mut b = Batch::empty();
        for part in rest.into_iter().flatten() {
            op.feed(part);
            while op.next(cx, &mut b)? {
                self.groups.take(&b, cx)?;
            }
        }
        Ok(())
    }

    /// Adds the workers' groups to `groups`, which has none: each part's new
    /// ones in the order of the parts. Gives back one of the operators.
    fn add_up(&mut self, mut workers: Vec<Worker<Own>>) -> Result<BoxedOp> {
        let mut spans = Vec::new();
        for (w, Worker { own, .. }) in workers.iter().enumerate() {
            let ends = own.began.iter().skip(1).map(|&(_, n)| n);
            for (&(part, from), to) in own.began.iter().zip(ends.chain([own.groups.len()])) {
                spans.push((part, w, from, to));
            }
        }
        spans.sort_unstable();
        if let [_] = workers[..] {
            // One worker did it all.
            let w = workers.remove(0);
            self.groups = w.own.groups;
            return Ok(w.op);
        }
        for (_, w, from, to) in spans {
            self.groups.merge(&workers[w].own.groups, from, to)?;
        }
        Ok(workers.swap_remove(0).op)
    }
}

/// Ends the job however its query's thread leaves it.
struct Closing(Arc<Job<Grouping>>);

impl Drop for Closing {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::{AggFunc, BinaryOp};
    use crate::func::Func;
    use crate::types::{Datum, Field, SqlType};

    #[test]
    fn nothing_random_is_computed_in_parts() {
        let input = vec![
            Field::new("a", SqlType::INT4, true),
            Field::new("b", SqlType::FLOAT8, true),
        ];
        let random = Func::all()
            .find(|f| f.is_volatile() && f.args().is_empty())
            .unwrap();
        let random = Expr::Func {
            func: random,
            args: vec![],
        };
        let count = |arg| AggExpr::new(AggFunc::Count, arg);
        let fine = |keys: &[Expr], a: &AggExpr| adds_up(keys, [a], &input).unwrap();
        let a = Expr::Column(0);
        assert!(fine(
            std::slice::from_ref(&a),
            &AggExpr::new(AggFunc::Sum, Some(a.clone()))
        ));
        assert!(!fine(
            &[],
            &AggExpr::new(AggFunc::Sum, Some(Expr::Column(1)))
        ));
        assert!(!fine(
            &[],
            &AggExpr::new(AggFunc::ArrayAgg, Some(a.clone()))
        ));
        assert!(!fine(&[a.clone(), random.clone()], &count(Some(a.clone()))));
        assert!(!fine(&[], &count(Some(random.clone()))));
        let mut some = count(Some(a.clone()));
        some.filter = Some(a.clone().binary(BinaryOp::Gt, Expr::lit(Datum::Int4(1))));
        assert!(fine(&[], &some));
        some.filter = Some(random.binary(BinaryOp::Eq, a));
        assert!(!fine(&[], &some));
    }
}
