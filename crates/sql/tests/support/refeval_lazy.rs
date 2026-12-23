//! Init values as the reference evaluator computes them.

use std::cell::{OnceCell, RefCell};

use pscale_exec::plan::InitValue;
use pscale_exec::scalar::eval::{Env, Init, eval_row};
use pscale_exec::scalar::init::LazyValues;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, SqlState};

use super::{Eval, Failure, NOW, Result, Tables};

/// Init values computed on first read, by this evaluator.
pub(super) struct RefLazy<'q> {
    pub(super) init: &'q [InitValue],
    pub(super) values: Vec<OnceCell<std::result::Result<Datum, Failure>>>,
    pub(super) params: &'q [Datum],
    pub(super) before: Tables,
    /// The first failure raised inside an init value, kept whole.
    pub(super) failed: RefCell<Option<Failure>>,
}

impl RefLazy<'_> {
    pub(super) fn env(&self) -> Env<'_> {
        Env {
            params: self.params,
            init: Init::Lazy(self),
            now: Some(NOW),
            ..Env::default()
        }
    }

    fn compute(&self, index: usize) -> Result<Datum> {
        let env = self.env();
        match &self.init[index] {
            InitValue::Expr(e) => eval_row(e, &[], &env).map_err(Failure::from),
            InitValue::Subquery(p) => {
                let mut tables = self.before.clone();
                let rows = Eval {
                    env,
                    tables: &mut tables,
                }
                .node(p)?;
                match rows.as_slice() {
                    [] => Ok(Datum::Null),
                    [r] => Ok(r[0].clone()),
                    _ => Err(ExecError::new(
                        SqlState::CardinalityViolation,
                        "more than one row returned by a subquery used as an expression",
                    )
                    .into()),
                }
            }
        }
    }

    pub(super) fn get(&self, index: usize) -> Result<Datum> {
        if let Some(v) = self.values[index].get() {
            return v.clone();
        }
        let v = self.compute(index);
        self.values[index].get_or_init(|| v).clone()
    }
}

impl LazyValues for RefLazy<'_> {
    fn get(&self, index: usize) -> pscale_exec::Result<Datum> {
        RefLazy::get(self, index).map_err(|f| {
            let e = ExecError::new(SqlState::DataCorrupted, f.message.clone());
            self.failed.borrow_mut().get_or_insert(f);
            e
        })
    }

    fn ready(&self, index: usize) -> bool {
        matches!(self.values[index].get(), Some(Ok(_)))
    }
}
