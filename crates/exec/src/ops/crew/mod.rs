//! One query on several cores: a scan's rows are cut into parts, and
//! whoever is free runs a copy of the operators above it over the next one.
//!
//! A query begins on its own thread alone. Once it has read a
//! few batches and cores are idle, [`Operator::split`](super::Operator::split)
//! has the scan give away what it has not read, in parts, and helpers join
//! ([`Crew`]). The query's thread goes on working too, so a job never
//! depends on a helper coming, and a helper may leave after any batch: what
//! it worked on is put down ([`job::Job`]) and taken up by the next.
//!
//! The answer is the one a single thread gives, whoever did what: rows come
//! in the scan's order ([`Gather`]), and only aggregates whose parts add up
//! exactly are computed in parts.

mod gather;
mod job;
mod pool;
mod steps;
#[cfg(test)]
pub(super) mod tests;

use std::fmt;
use std::sync::Arc;

use super::{BoxedOp, Context, Settings, TableSource, ValuesOp};
use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::plan::{PhysicalPlan, Query};
use crate::scalar::eval::{Env, Init, LazyValues, Patterns};
use crate::types::Datum;

pub(super) use gather::Gather;
pub use job::Part;
pub(super) use job::{Job, Task, Turn, Worker};
pub use pool::Pool;
pub(super) use steps::{Slot, Steps, take};

/// Work that others can help with.
pub trait Help: Send + Sync {
    /// Works on it until nothing is left to begin, or `stay`, asked after
    /// each batch, says to leave.
    fn help(&self, stay: &mut dyn FnMut() -> bool);
}

/// The threads that help queries with idle cores.
pub trait Crew: Send + Sync {
    /// How many cores run no session now. Asked after each batch, so it is
    /// cheap.
    fn idle(&self) -> usize;

    /// Asks for up to `most` helpers at `work` in all, as many as there are
    /// idle cores for. They leave when a session needs their core, and are
    /// asked for again after the next batch.
    fn call(&self, work: &Arc<dyn Help>, most: usize);

    /// Waits until nobody helps with `work` and no handle to it is kept.
    /// Whoever helps leaves as soon as nothing is left to begin.
    fn dismiss(&self, work: &Arc<dyn Help>);

    /// Runs `wait`, for which the query's thread sleeps.
    fn sleep(&self, wait: &mut dyn FnMut()) {
        wait();
    }
}

/// Who may help a query, and how many at once.
#[derive(Clone)]
pub struct Helpers {
    /// The node's.
    pub crew: Arc<dyn Crew>,
    /// The most that work on one of its operators beside its own thread.
    pub most: usize,
    /// Batches it reads alone: about a millisecond of a scan, which is what
    /// waking others is worth.
    pub start: u32,
    /// For how many batches in a row cores must be idle before helpers are
    /// asked for: short queries that come and go leave gaps not worth
    /// filling.
    pub calm: u32,
}

impl Helpers {
    /// Up to `most` threads of `crew`, asked for as the node does.
    pub fn new(crew: Arc<dyn Crew>, most: usize) -> Helpers {
        Helpers {
            crew,
            most,
            start: 12,
            calm: 4,
        }
    }

    /// Whether one is allowed and a core idle for it.
    pub(super) fn may_come(&self) -> bool {
        self.most > 0 && self.crew.idle() > 0
    }
}

impl fmt::Debug for Helpers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Helpers({})", self.most)
    }
}

/// What operators on other threads need of a run: all it reads, owned.
pub(crate) struct Shared {
    pub(crate) helpers: Helpers,
    pub(crate) settings: Settings,
    pub(crate) source: Arc<dyn TableSource + Send + Sync>,
    /// How many init values the query has.
    inits: usize,
}

impl Shared {
    pub(crate) fn new(
        helpers: Helpers,
        settings: &Settings,
        source: &Arc<dyn TableSource + Send + Sync>,
        query: &Query,
    ) -> Shared {
        Shared {
            helpers,
            settings: Settings {
                helpers: None,
                ..settings.clone()
            },
            source: Arc::clone(source),
            inits: query.init.len(),
        }
    }

    /// The same for a part of the plan that reads the rows of `source`.
    pub(crate) fn over(&self, source: &Arc<dyn TableSource + Send + Sync>) -> Shared {
        Shared {
            helpers: self.helpers.clone(),
            settings: self.settings.clone(),
            source: Arc::clone(source),
            inits: self.inits,
        }
    }

    /// The regular expressions a thread reads while it helps.
    fn patterns(&self) -> Patterns {
        Patterns::new(self.settings.interrupt.clone())
    }

    fn context<'a>(&'a self, init: &'a Known, patterns: &'a Patterns) -> Context<'a> {
        let s = &self.settings;
        Context {
            env: Env {
                params: &s.params,
                init: Init::Lazy(init),
                style: &s.style,
                now: s.now,
                session: s.session.as_deref(),
                budget: Some(&s.budget),
                patterns: Some(patterns),
            },
            source: &*self.source,
            interrupt: s.interrupt.as_deref(),
        }
    }
}

/// The init values computed when a job began.
pub struct Known(Vec<Option<Datum>>);

impl Known {
    fn of(cx: &Context<'_>, n: usize) -> Result<Known> {
        let init = &cx.env.init;
        let value = |i| init.ready(i).then(|| init.get(i)).transpose();
        Ok(Known((0..n).map(value).collect::<Result<_>>()?))
    }

    /// Whether `e` gives the same on any thread at any time: it calls
    /// nothing volatile and reads no init value that is not computed yet.
    pub(super) fn allows(&self, e: &Expr) -> bool {
        let mut fine = !e.is_volatile();
        e.visit(&mut |x| {
            match x {
                Expr::InitRef { index, .. } => fine &= self.ready(*index),
                // Its operators are of one thread.
                Expr::Subplan { .. } => fine = false,
                _ => {}
            }
        });
        fine
    }
}

impl LazyValues for Known {
    fn get(&self, index: usize) -> Result<Datum> {
        // Copies are made only of operators whose values are all here.
        let unknown = || ExecError::new(SqlState::InternalError, "an init value not computed");
        let value = self.0.get(index).cloned().flatten();
        value.ok_or_else(unknown)
    }

    fn ready(&self, index: usize) -> bool {
        matches!(self.0.get(index), Some(Some(_)))
    }
}

/// Counts a query's batches, to tell when to ask for help.
#[derive(Default)]
pub(super) struct Watch {
    batches: u32,
    /// Batches in a row after which cores were idle.
    calm: u32,
    /// Batches to read before the next try to split.
    next: u32,
}

impl Watch {
    /// Whether helpers may be asked for after another batch.
    pub(super) fn calm(&mut self, helpers: &Helpers) -> bool {
        self.calm = if helpers.may_come() { self.calm + 1 } else { 0 };
        self.calm >= helpers.calm
    }

    /// Whether to split now, after another batch of a query that works alone.
    pub(super) fn begins(&mut self, helpers: &Helpers) -> bool {
        self.batches = self.batches.saturating_add(1);
        if !self.calm(helpers) || self.batches < self.next.max(helpers.start) {
            return false;
        }
        // A scan that cannot be cut now is asked again much later.
        self.next = self.batches.saturating_mul(4);
        true
    }
}

/// Whether `plan`'s operators may run over parts of their scan: those from
/// it down to the scan that drives them do nothing but pass its rows on.
pub(super) fn spreads(plan: &PhysicalPlan) -> bool {
    use PhysicalPlan as P;
    let down = match plan {
        P::SeqScan { .. } => true,
        P::IndexScan { backward, .. } => !backward,
        P::Keyed { input, .. } | P::Filter { input, .. } | P::Project { input, .. } => {
            spreads(input)
        }
        P::HashJoin { left, .. } | P::NestedLoopJoin { left, .. } => spreads(left),
        _ => false,
    };
    down && !plan.exprs().into_iter().any(Expr::is_volatile)
}

/// Cuts what `op` has left to read into parts and makes a job of them, `op`
/// with `own` the first of its workers. None if that cannot be done now, and
/// `op` goes on alone.
pub(super) fn begin<T: Task>(
    op: &mut BoxedOp,
    own: impl FnOnce() -> T::Own,
    task: impl FnOnce(&Known) -> Option<T>,
    shared: &Arc<Shared>,
    cx: &Context<'_>,
) -> Result<Option<Arc<Job<T>>>> {
    let known = Known::of(cx, shared.inits)?;
    let (Some(copy), Some(task)) = (op.fork(&known), task(&known)) else {
        return Ok(None);
    };
    let parts = op.split()?;
    if parts.is_empty() {
        return Ok(None);
    }
    let nothing: BoxedOp = Box::new(ValuesOp::new(Arc::clone(copy.schema()), Vec::new()));
    let first = Worker {
        op: std::mem::replace(op, nothing),
        own: own(),
        part: Some(0),
        batch: Batch::empty(),
    };
    let job = Job::new(task, Arc::clone(shared), known, copy, first, parts);
    Ok(Some(Arc::new(job)))
}
