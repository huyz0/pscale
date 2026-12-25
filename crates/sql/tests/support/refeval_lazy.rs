//! Init values as the reference evaluator computes them.

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

use pscale_exec::batch::Sel;
use pscale_exec::eval::Val;
use pscale_exec::plan::{Gives, InitValue, PhysicalPlan, Query, Recursion};
use pscale_exec::scalar::eval::{Env, Init, eval_row};
use pscale_exec::scalar::init::LazyValues;
use pscale_exec::types::{Datum, SqlType};
use pscale_exec::{ExecError, SqlState};

use super::{Eval, Failure, NOW, Result, Tables};

/// A query's result rows. Init expressions run first, in order; an init subquery runs when
/// a row first reads it, as Postgres runs an initplan, over the tables as they were before
/// the statement.
pub fn run(q: &Query, tables: &mut Tables, params: &[Datum]) -> Result<Vec<Vec<Datum>>> {
    let lazy = RefLazy {
        init: &q.init,
        values: q.init.iter().map(|_| OnceCell::new()).collect(),
        params,
        before: tables.clone(),
        failed: RefCell::new(None),
        rows: RefCell::default(),
    };
    let outcome = (|| {
        for (i, v) in q.init.iter().enumerate() {
            match v {
                // Waits for the settings; its constant parts raise all the same.
                InitValue::Expr(e) if e.is_stable() => e.check_constants(params)?,
                InitValue::Expr(_) => {
                    lazy.get(i)?;
                }
                _ => {}
            }
        }
        let env = lazy.env();
        Eval {
            env,
            tables,
            lazy: &lazy,
        }
        .node(&q.root)
    })();
    // A failure inside an init subquery crossed the executor's error type: report it as raised.
    outcome.map_err(|e| lazy.failed.borrow_mut().take().unwrap_or(e))
}

/// Init values computed on first read, by this evaluator.
pub(super) struct RefLazy<'q> {
    pub(super) init: &'q [InitValue],
    pub(super) values: Vec<OnceCell<std::result::Result<Datum, Failure>>>,
    pub(super) params: &'q [Datum],
    pub(super) before: Tables,
    /// The first failure raised inside an init value, kept whole.
    pub(super) failed: RefCell<Option<Failure>>,
    /// The rows of the init values that are rows, once computed.
    pub(super) rows: RefCell<BTreeMap<usize, Vec<Vec<Datum>>>>,
}

/// The steps after which a recursion is taken to go on for ever: only a `LIMIT` above it ends one
/// that does, and has its rows by then.
const STEPS: usize = 5_000;

impl RefLazy<'_> {
    fn run(&self, p: &PhysicalPlan) -> Result<Vec<Vec<Datum>>> {
        let mut tables = self.before.clone();
        let mut eval = Eval {
            env: self.env(),
            tables: &mut tables,
            lazy: self,
        };
        eval.node(p)
    }

    pub(super) fn rows(&self, index: usize) -> Result<Vec<Vec<Datum>>> {
        if let Some(rows) = self.rows.borrow().get(&index) {
            return Ok(rows.clone());
        }
        let rows = match &self.init[index] {
            InitValue::Rows(p) => self.run(p)?,
            InitValue::Recursion(r) => self.recursion(r)?,
            other => panic!("init value {other:?} read as rows"),
        };
        self.rows.borrow_mut().insert(index, rows.clone());
        Ok(rows)
    }

    /// The init values for a part of the query in which those from `first` on are others.
    fn within(&self, first: usize) -> RefLazy<'_> {
        let rows = self.rows.borrow();
        let known = |(i, v): (usize, &OnceCell<_>)| match i < first {
            true => v.clone(),
            false => OnceCell::new(),
        };
        RefLazy {
            init: self.init,
            values: self.values.iter().enumerate().map(known).collect(),
            params: self.params,
            before: self.before.clone(),
            failed: RefCell::new(None),
            rows: RefCell::new(rows.range(..first).map(|(k, v)| (*k, v.clone())).collect()),
        }
    }

    /// The rows that the subquery at `index` has for `args`: everything in it is computed anew.
    pub(super) fn subquery(&self, index: usize, args: Vec<Datum>) -> Result<Vec<Vec<Datum>>> {
        let InitValue::Subplan(s) = &self.init[index] else {
            panic!("init value {index} read as a subquery");
        };
        let inner = self.within(s.first);
        assert_eq!(args.len(), s.outer);
        for (v, d) in inner.values[s.first..].iter().zip(args) {
            assert!(v.set(Ok(d)).is_ok());
        }
        let rows = inner.run(&s.plan);
        rows.map_err(|e| inner.failed.borrow_mut().take().unwrap_or(e))
    }

    fn answer(&self, index: usize, mut args: Vec<Datum>) -> Result<Datum> {
        let any = |tests: Vec<Datum>| {
            let is = |b| tests.iter().any(|d| matches!(d, Datum::Bool(x) if *x == b));
            match (is(true), tests.iter().any(Datum::is_null)) {
                (true, _) => Datum::Bool(true),
                (false, true) => Datum::Null,
                (false, false) => Datum::Bool(false),
            }
        };
        let gives = match &self.init[index] {
            InitValue::Set(p) => {
                let asked = args.remove(0);
                let test = |r: Vec<Datum>| match asked.is_null() || r[0].is_null() {
                    true => Datum::Null,
                    false => Datum::Bool(super::same(&r, std::slice::from_ref(&asked))),
                };
                return Ok(any(self.run(p)?.into_iter().map(test).collect()));
            }
            InitValue::Subplan(s) => s.gives,
            other => panic!("init value {other:?} read as a subquery"),
        };
        let mut rows = self.subquery(index, args)?;
        Ok(match gives {
            Gives::Exists => Datum::Bool(!rows.is_empty()),
            Gives::Any => any(rows.into_iter().map(|mut r| r.remove(0)).collect()),
            Gives::One | Gives::Rows => match rows.len() {
                0 => Datum::Null,
                1 => rows.remove(0).remove(0),
                _ => return Err(more_than_one()),
            },
        })
    }

    /// Everything that the step reads is computed anew for each.
    fn recursion(&self, r: &Recursion) -> Result<Vec<Vec<Datum>>> {
        let (mut all, mut new) = (Vec::new(), self.run(&r.start)?);
        for _ in 0..STEPS {
            let mut added: Vec<Vec<Datum>> = Vec::new();
            for row in new {
                let known = |rows: &[Vec<Datum>]| rows.iter().any(|x| super::same(x, &row));
                if !r.distinct || !known(&all) && !known(&added) {
                    added.push(row);
                }
            }
            if added.is_empty() {
                break;
            }
            all.extend(added.iter().cloned());
            let step = self.within(r.work);
            step.rows.borrow_mut().insert(r.work, added);
            new = step
                .run(&r.step)
                .map_err(|e| step.failed.borrow_mut().take().unwrap_or(e))?;
        }
        Ok(all)
    }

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
                let rows = self.run(p)?;
                match rows.as_slice() {
                    [] => Ok(Datum::Null),
                    [r] => Ok(r[0].clone()),
                    _ => Err(more_than_one()),
                }
            }
            other => panic!("init value {other:?} read as one value"),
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

fn more_than_one() -> Failure {
    ExecError::new(
        SqlState::CardinalityViolation,
        "more than one row returned by a subquery used as an expression",
    )
    .into()
}

impl RefLazy<'_> {
    /// Keeps the first failure for who runs the query.
    fn outcome<T>(&self, of: Result<T>) -> pscale_exec::Result<T> {
        of.map_err(|f| {
            let e = ExecError::new(SqlState::DataCorrupted, f.message.clone());
            self.failed.borrow_mut().get_or_insert(f);
            e
        })
    }
}

impl LazyValues for RefLazy<'_> {
    fn subplan(
        &self,
        index: usize,
        args: &[Val<'_>],
        ty: SqlType,
        of: (usize, Sel<'_>),
    ) -> pscale_exec::Result<Val<'static>> {
        assert_eq!(of.0, 1, "this evaluator goes by the row");
        let args = args.iter().map(|a| match a {
            Val::Const(d, _) => d.clone(),
            Val::Col(c) => c.datum(0),
        });
        let made = self.answer(index, args.collect());
        self.outcome(made).map(|d| Val::Const(d, ty))
    }

    fn get(&self, index: usize) -> pscale_exec::Result<Datum> {
        self.outcome(RefLazy::get(self, index))
    }

    fn ready(&self, index: usize) -> bool {
        matches!(self.values[index].get(), Some(Ok(_)))
    }
}
