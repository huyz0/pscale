//! What a statement computes before its rows, or beside them: the values of subqueries and the
//! rows of the queries of a `WITH`.

use pscale_exec::plan::{InitValue, Recursion};
use pscale_exec::types::Field;

use super::build::{self, Builder};
use super::{PlanSettings, Sizes, estimate, prepare, reorder};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, JoinKind, Rel};
use crate::types::SqlType;

/// One of them; each reads only those before it.
pub(crate) enum Init {
    /// The one value of a relation.
    Value(Rel),
    /// Rows that several may read.
    Rows(Rel),
    /// Those that a recursion's last step added.
    Work(Vec<(ColId, SqlType)>),
    /// A recursion's rows.
    Recursion {
        start: Rel,
        step: Rel,
        /// Whether equal rows are one.
        distinct: bool,
        /// Which init is its `Work`.
        work: usize,
    },
}

/// Postgres's guess of the rows of a step for each of the start (`recursive_worktable_factor`).
const WORK_FACTOR: f64 = 10.0;

fn ids(rel: &Rel) -> Vec<ColId> {
    rel.output().into_iter().map(|(id, _)| id).collect()
}

impl Init {
    /// Its relations.
    pub fn rels_mut(&mut self) -> impl Iterator<Item = &mut Rel> {
        let (one, two) = match self {
            Init::Value(r) | Init::Rows(r) => (Some(r), None),
            Init::Work(_) => (None, None),
            Init::Recursion { start, step, .. } => (Some(start), Some(step)),
        };
        one.into_iter().chain(two)
    }

    /// The columns that it gives, all of which its readers may read.
    pub fn output(&self) -> Vec<ColId> {
        match self {
            Init::Value(r) => ids(r).into_iter().take(1).collect(),
            Init::Rows(r) => ids(r),
            Init::Work(cols) => cols.iter().map(|(id, _)| *id).collect(),
            Init::Recursion { start, step, .. } => [ids(start), ids(step)].concat(),
        }
    }
}

/// Writes to the references in `rel` how many rows each of the inits has.
fn note(rel: &mut Rel, rows: &[f64]) {
    if let Rel::Common(c) = rel {
        c.rows = rows.get(c.id as usize).copied().unwrap_or(0.0);
    }
    rel.inputs_mut().for_each(|r| note(r, rows));
}

/// Prepares every init and then what reads them, `rest`.
pub(super) fn prepare_all(
    inits: &mut [Init],
    rest: &mut Rel,
    by: (&Sizes, &PlanSettings),
) -> SqlResult<()> {
    let mut rows: Vec<f64> = Vec::with_capacity(inits.len());
    let ready = |rel: &mut Rel, rows: &[f64]| -> SqlResult<f64> {
        if !rows.is_empty() {
            note(rel, rows);
        }
        let taken = std::mem::replace(rel, crate::bind::one_row());
        *rel = prepare(taken, by)?;
        Ok(estimate::rows(rel))
    };
    for i in 0..inits.len() {
        // A recursion's start says how many rows its step reads, and is planned before.
        let owner = |init: &Init| matches!(init, Init::Recursion { work, .. } if *work == i);
        let made = match &mut inits[i] {
            Init::Value(rel) => ready(rel, &rows).map(|_| 1.0)?,
            Init::Rows(rel) => ready(rel, &rows)?,
            Init::Work(_) => match inits[i..].iter_mut().find(|n| owner(n)) {
                Some(Init::Recursion { start, .. }) => WORK_FACTOR * ready(start, &rows)?,
                _ => 1.0,
            },
            Init::Recursion {
                start, step, work, ..
            } => {
                let step_rows = ready(step, &rows)?;
                work_first(step, *work as u32);
                estimate::rows(start) + WORK_FACTOR * step_rows
            }
        };
        rows.push(made);
    }
    ready(rest, &rows)?;
    Ok(())
}

/// Puts what reads the last step's rows on the left of the inner joins of `rel`, in whose step it
/// is: what is on the right is then hashed once for all steps.
fn work_first(rel: &mut Rel, work: u32) {
    if let Rel::Join {
        kind: JoinKind::Inner,
        left,
        right,
        ..
    } = rel
    {
        let reads = |r: &Rel| r.reads_common(&|id| id == work);
        if reads(right) && !reads(left) {
            std::mem::swap(left, right);
        }
    }
    rel.inputs_mut().for_each(|r| work_first(r, work));
}

impl Builder<'_> {
    /// Builds `init`, of which readers want the columns in `needed`.
    pub(super) fn init(&mut self, init: &Init) -> SqlResult<InitValue> {
        let mut plan = |rel: &Rel, ids: &[ColId]| reorder(self.rel(rel)?, ids);
        Ok(match init {
            Init::Value(r) => InitValue::Subquery(Box::new(plan(r, &init.output())?)),
            Init::Rows(r) => InitValue::Rows(Box::new(plan(r, &ids(r))?)),
            Init::Work(cols) => InitValue::Work(fields(cols)?),
            Init::Recursion {
                start,
                step,
                distinct,
                work,
            } => InitValue::Recursion(Box::new(Recursion {
                start: plan(start, &ids(start))?,
                step: plan(step, &ids(step))?,
                distinct: *distinct,
                work: *work,
            })),
        })
    }
}

/// The executor's columns for `cols`.
pub(super) fn fields(cols: &[(ColId, SqlType)]) -> SqlResult<Vec<Field>> {
    let field = |(id, t): &(ColId, SqlType)| {
        let ty = super::lower::ty(*t)?;
        Ok::<_, SqlError>(Field::new(build::name(*id), ty, true))
    };
    cols.iter().map(field).collect()
}
