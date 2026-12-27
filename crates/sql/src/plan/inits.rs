//! What a statement computes before its rows, or beside them: the values of subqueries and the
//! rows of the queries of a `WITH`.

use std::sync::Arc;

use pscale_exec::plan::{Gives, InitValue, Known, Recursion, Subplan};
use pscale_exec::types::Field;

use super::build::{self, Builder};
use super::joined::Beside;
use super::{By, estimate, prepare, reorder};
use crate::bind::Statement;
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, JoinKind, Rel};
use crate::types::SqlType;

/// One of them; each reads only those before it.
pub(crate) enum Init {
    /// The one value of a relation.
    Value(Rel),
    /// A value of the row around the `Subplan` after it.
    Outer(SqlType),
    /// A subquery that runs for each row that asks, of which the inits from `first` on are `outer`
    /// values that it reads.
    Subplan {
        first: usize,
        outer: usize,
        rel: Rel,
        gives: Gives,
        /// The `Set` that tells the same, for the last of what it reads.
        known: Option<usize>,
    },
    /// Values to look others up in.
    Set(Rel),
    /// Rows that several may read.
    Rows(Rel),
    /// The rows that a write returns.
    Write(Box<Write>),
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

/// How many rows can be read and hashed while a subquery runs once.
const RUN: f64 = 50.0;

/// The rows of the tables in `rel`.
fn read(rel: &Rel) -> f64 {
    let own = match rel {
        Rel::Scan { .. } => estimate::rows(rel),
        _ => 0.0,
    };
    own + rel.inputs().map(read).sum::<f64>()
}

/// A write in a `WITH`.
pub(crate) struct Write {
    pub stmt: Statement,
    /// What the query is called.
    pub name: Arc<str>,
    /// What its rows are joined to.
    pub beside: Option<Beside>,
}

impl Write {
    /// Its relations: what it reads its rows from, that of an `ON CONFLICT`, and the recheck.
    fn rels_mut(&mut self) -> [Option<&mut Rel>; 3] {
        let [source, met] = self.stmt.sources_mut();
        let recheck = self.beside.as_mut().and_then(|b| b.recheck.as_mut());
        [source, met, recheck]
    }
}

/// Postgres's guess of the rows of a step for each of the start (`recursive_worktable_factor`).
const WORK_FACTOR: f64 = 10.0;

fn ids(rel: &Rel) -> Vec<ColId> {
    rel.output().into_iter().map(|(id, _)| id).collect()
}

impl Init {
    /// Its relations.
    pub fn rels_mut(&mut self) -> impl Iterator<Item = &mut Rel> {
        let all = match self {
            Init::Value(r) | Init::Rows(r) | Init::Set(r) | Init::Subplan { rel: r, .. } => {
                [Some(r), None, None]
            }
            Init::Write(w) => w.rels_mut(),
            Init::Work(_) | Init::Outer(_) => [None, None, None],
            Init::Recursion { start, step, .. } => [Some(start), Some(step), None],
        };
        all.into_iter().flatten()
    }

    /// The columns that it gives, all of which its readers may read.
    pub fn output(&self) -> Vec<ColId> {
        match self {
            Init::Value(r) | Init::Set(r) => ids(r).into_iter().take(1).collect(),
            Init::Subplan { rel, gives, .. } => match gives {
                Gives::Exists => Vec::new(),
                Gives::One | Gives::Any => ids(rel).into_iter().take(1).collect(),
                Gives::Rows => ids(rel),
            },
            Init::Outer(_) => Vec::new(),
            Init::Rows(r) => ids(r),
            Init::Write(w) => w.stmt.returned().iter().map(|(id, _)| *id).collect(),
            Init::Work(cols) => cols.iter().map(|(id, _)| *id).collect(),
            Init::Recursion { start, step, .. } => [ids(start), ids(step)].concat(),
        }
    }
}

/// Writes to the references in `rel` how many rows each of the inits has, and may have.
fn note(rel: &mut Rel, rows: &[(f64, f64)]) {
    if let Rel::Common(c) = rel {
        (c.rows, c.most) = { rows.get(c.id as usize).copied() }.unwrap_or((c.rows, c.most));
    }
    if let Rel::Lateral {
        index, rows: of, ..
    } = rel
    {
        *of = rows.get(*index).map_or(0.0, |r| r.0);
    }
    rel.inputs_mut().for_each(|r| note(r, rows));
}

/// The rows of what gives one.
const ONE: (f64, f64) = (1.0, 1.0);

/// Prepares every init and then what reads them, `rest`.
pub(super) fn prepare_all(inits: &mut [Init], rest: &mut Rel, by: By<'_>) -> SqlResult<()> {
    let mut rows: Vec<(f64, f64)> = Vec::with_capacity(inits.len());
    let ready = |rel: &mut Rel, rows: &[(f64, f64)]| -> SqlResult<(f64, f64)> {
        if !rows.is_empty() {
            note(rel, rows);
        }
        let taken = std::mem::replace(rel, crate::bind::one_row());
        *rel = prepare(taken, by)?;
        Ok((estimate::rows(rel), estimate::most(rel)))
    };
    for i in 0..inits.len() {
        // A recursion's start says how many rows its step reads, and is planned before.
        let owner = |init: &Init| matches!(init, Init::Recursion { work, .. } if *work == i);
        let made = match &mut inits[i] {
            Init::Value(rel) => ready(rel, &rows).map(|_| ONE)?,
            Init::Rows(rel) | Init::Set(rel) | Init::Subplan { rel, .. } => ready(rel, &rows)?,
            Init::Outer(_) => ONE,
            Init::Write(w) => {
                let mut made = (0.0, 0.0);
                for (i, rel) in w.rels_mut().into_iter().enumerate() {
                    let rows = rel.map(|rel| ready(rel, &rows)).transpose()?;
                    if i == 0 {
                        made = rows.unwrap_or(made);
                    }
                }
                made
            }
            Init::Work(_) => match inits[i..].iter_mut().find(|n| owner(n)) {
                Some(Init::Recursion { start, .. }) => {
                    let (rows, most) = ready(start, &rows)?;
                    (WORK_FACTOR * rows, WORK_FACTOR * most)
                }
                _ => ONE,
            },
            Init::Recursion {
                start, step, work, ..
            } => {
                let (rows, most) = ready(step, &rows)?;
                work_first(step, *work as u32);
                (
                    estimate::rows(start) + WORK_FACTOR * rows,
                    estimate::most(start) + WORK_FACTOR * most,
                )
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
        if let Init::Write(w) = init {
            let plan = super::statement::root(self, w.stmt.clone(), w.beside.as_ref())?;
            return Ok(InitValue::Write(Box::new(plan), Arc::clone(&w.name)));
        }
        let mut plan = |rel: &Rel, ids: &[ColId]| reorder(self.rel(rel)?, ids);
        Ok(match init {
            Init::Value(r) => InitValue::Subquery(Box::new(plan(r, &init.output())?)),
            Init::Outer(ty) => InitValue::Outer(super::lower::ty(*ty)?),
            Init::Set(r) => InitValue::Set(Box::new(plan(r, &init.output())?)),
            // Nobody asks which columns it has.
            Init::Subplan {
                first,
                outer,
                rel,
                gives,
                known,
            } => InitValue::Subplan(Box::new(Subplan {
                first: *first,
                outer: *outer,
                plan: match gives {
                    Gives::Exists => self.rel(rel)?.plan,
                    _ => plan(rel, &init.output())?,
                },
                gives: *gives,
                known: known.map(|set| Known {
                    set,
                    after: (read(rel) / RUN).clamp(1.0, f64::from(u32::MAX)) as u32,
                }),
            })),
            Init::Rows(r) => InitValue::Rows(Box::new(plan(r, &ids(r))?)),
            Init::Write(_) => unreachable!("planned above"),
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
