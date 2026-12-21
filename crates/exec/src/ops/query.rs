//! Running a [`Query`]: its init values as Postgres runs initplans. An
//! expression is computed before the first row, as Postgres folds it at
//! plan time; a scalar subquery the first time a row reads it, and kept,
//! so a `CASE` arm, an `AND` decided earlier or an empty input never runs
//! it (and never raises its `21000`).

use std::cell::{OnceCell, RefCell};

use super::{Context, TableSource, build};
use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{InitValue, Query};
use crate::scalar::eval::{Env, Init, LazyValues, eval_row};
use crate::types::Datum;

/// The init values of one run, each computed once: its value or its
/// error, so a failing subquery is not run again by a later read.
struct Lazy<'q> {
    init: &'q [InitValue],
    values: Vec<OnceCell<Result<Datum>>>,
    /// The kept values' heap bytes.
    held: RefCell<Reservation>,
    env: Env<'q>,
    source: &'q dyn TableSource,
    budget: &'q MemoryBudget,
}

impl Lazy<'_> {
    fn compute(&self, index: usize) -> Result<Datum> {
        let env = Env {
            init: Init::Lazy(self),
            ..self.env
        };
        match &self.init[index] {
            InitValue::Expr(e) => eval_row(e, &[], &env),
            InitValue::Subquery(p) => {
                let cx = Context {
                    env,
                    source: self.source,
                };
                let mut op = build(p, self.budget)?;
                let mut b = Batch::empty();
                let mut value = None;
                while op.next(&cx, &mut b)? {
                    for i in 0..b.rows() {
                        if value.is_some() {
                            return Err(ExecError::new(
                                SqlState::CardinalityViolation,
                                "more than one row returned by a subquery used as an expression",
                            ));
                        }
                        value = b.row(i).into_iter().next();
                    }
                }
                Ok(value.unwrap_or(Datum::Null))
            }
        }
    }
}

impl LazyValues for Lazy<'_> {
    fn get(&self, index: usize) -> Result<Datum> {
        if let Some(v) = self.values[index].get() {
            return v.clone();
        }
        let v = self.compute(index).and_then(|d| {
            self.held.borrow_mut().grow(heap_bytes(&d))?;
            Ok(d)
        });
        self.values[index].get_or_init(|| v).clone()
    }

    fn ready(&self, index: usize) -> bool {
        matches!(self.values[index].get(), Some(Ok(_)))
    }
}

fn heap_bytes(d: &Datum) -> usize {
    match d {
        Datum::Text(s) => s.len(),
        Datum::Bytea(b) => b.len(),
        _ => 0,
    }
}

/// Runs `q` and returns its rows; `env` gives the parameters, date style
/// and clock (its init values are `q`'s).
pub fn run_query(
    q: &Query,
    budget: &MemoryBudget,
    env: Env<'_>,
    source: &dyn TableSource,
) -> Result<Vec<Vec<Datum>>> {
    q.schema()?;
    let lazy = Lazy {
        init: &q.init,
        values: q.init.iter().map(|_| OnceCell::new()).collect(),
        env,
        source,
        budget,
        held: RefCell::new(budget.reservation()),
    };
    for (i, v) in q.init.iter().enumerate() {
        if matches!(v, InitValue::Expr(_)) {
            lazy.get(i)?;
        }
    }
    let cx = Context {
        env: Env {
            init: Init::Lazy(&lazy),
            ..env
        },
        source,
    };
    let mut op = build(&q.root, budget)?;
    super::collect(op.as_mut(), &cx)
}
