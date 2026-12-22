//! The reference evaluator: a row-at-a-time interpreter of the executor's plan, written for
//! clarity, which runs the result oracle's plans (the answers come from Postgres, not from it).

use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::BTreeMap;

use pscale_exec::expr::Expr;
use pscale_exec::plan::{InitValue, JoinKind, KeyBound, PhysicalPlan as P, Query, SortKey};
use pscale_exec::scalar::eval::{Env, Init, eval_row};
use pscale_exec::scalar::init::LazyValues;
use pscale_exec::scalar::ops;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, SqlState};

/// An error as the client sees it: SQLSTATE and message.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The SQLSTATE.
    pub code: String,
    /// The primary message.
    pub message: String,
}

impl From<ExecError> for Failure {
    fn from(e: ExecError) -> Self {
        Failure {
            code: e.state.code().to_string(),
            message: e.message,
        }
    }
}

fn fail(code: &str, message: impl Into<String>) -> Failure {
    Failure {
        code: code.to_string(),
        message: message.into(),
    }
}

type Result<T> = std::result::Result<T, Failure>;

#[path = "refeval_agg.rs"]
mod agg;
#[path = "refeval_dml.rs"]
mod dml;

/// Tables by id, each its rows in key order.
pub type Tables = BTreeMap<u64, Vec<Vec<Datum>>>;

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
        Eval { env, tables }.node(&q.root)
    })();
    // A failure inside an init subquery crossed the executor's error type: report it as raised.
    outcome.map_err(|e| lazy.failed.borrow_mut().take().unwrap_or(e))
}

/// Init values computed on first read, by this evaluator.
struct RefLazy<'q> {
    init: &'q [InitValue],
    values: Vec<OnceCell<std::result::Result<Datum, Failure>>>,
    params: &'q [Datum],
    before: Tables,
    /// The first failure raised inside an init value, kept whole.
    failed: RefCell<Option<Failure>>,
}

impl RefLazy<'_> {
    fn env(&self) -> Env<'_> {
        Env {
            params: self.params,
            init: Init::Lazy(self),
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

    fn get(&self, index: usize) -> Result<Datum> {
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

struct Eval<'a, 't> {
    env: Env<'a>,
    tables: &'t mut Tables,
}

fn truthy(d: &Datum) -> bool {
    *d == Datum::Bool(true)
}

/// Postgres's order of two values of one type, nulls as `nulls_first` says.
fn order(a: &Datum, b: &Datum, descending: bool, nulls_first: bool) -> Ordering {
    match (a.is_null(), b.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => {
            if nulls_first {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, true) => {
            if nulls_first {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, false) => {
            let o = ops::cmp(a, b);
            if descending { o.reverse() } else { o }
        }
    }
}

/// Equal as grouping and `DISTINCT` see it: nulls equal each other.
fn same(a: &[Datum], b: &[Datum]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| match (x.is_null(), y.is_null()) {
            (true, true) => true,
            (false, false) => ops::cmp(x, y) == Ordering::Equal,
            _ => false,
        })
}

impl Eval<'_, '_> {
    fn eval(&self, e: &Expr, row: &[Datum]) -> Result<Datum> {
        Ok(eval_row(e, row, &self.env)?)
    }

    /// A qual as Postgres's `ExecQual` runs it: its top-level `AND` arms in order, stopping at
    /// the first that is not true (false or null), so a later arm is never evaluated.
    fn keep(&self, filter: Option<&Expr>, row: &[Datum]) -> Result<bool> {
        match filter {
            Some(Expr::And(arms)) => {
                for a in arms {
                    if !truthy(&self.eval(a, row)?) {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Some(f) => Ok(truthy(&self.eval(f, row)?)),
            None => Ok(true),
        }
    }

    fn scan(
        &self,
        table: u64,
        rows: Vec<Vec<Datum>>,
        projection: &[usize],
        filter: Option<&Expr>,
    ) -> Result<Vec<Vec<Datum>>> {
        let _ = table;
        let mut out = Vec::new();
        for r in rows {
            if self.keep(filter, &r)? {
                out.push(projection.iter().map(|&i| r[i].clone()).collect());
            }
        }
        Ok(out)
    }

    fn bound(&self, b: Option<&KeyBound>) -> Result<Option<(Vec<Datum>, bool)>> {
        b.map(|b| {
            Ok((
                b.values
                    .iter()
                    .map(|v| self.eval(v, &[]))
                    .collect::<Result<_>>()?,
                b.inclusive,
            ))
        })
        .transpose()
    }

    fn node(&mut self, p: &P) -> Result<Vec<Vec<Datum>>> {
        Ok(match p {
            P::Values { rows, .. } => rows
                .iter()
                .map(|r| r.iter().map(|e| self.eval(e, &[])).collect())
                .collect::<Result<_>>()?,
            P::SeqScan {
                table,
                projection,
                filter,
            } => {
                let rows = self.tables.get(&table.id).cloned().unwrap_or_default();
                self.scan(table.id, rows, projection, filter.as_ref())?
            }
            P::PkGet {
                table,
                key,
                projection,
                filter,
            } => {
                let key: Vec<Datum> = key
                    .iter()
                    .map(|k| self.eval(k, &[]))
                    .collect::<Result<_>>()?;
                let rows = self.tables.get(&table.id).cloned().unwrap_or_default();
                let hit: Vec<Vec<Datum>> = rows
                    .into_iter()
                    .filter(|r| {
                        let pk: Vec<Datum> =
                            table.primary_key.iter().map(|&i| r[i].clone()).collect();
                        !key.iter().any(Datum::is_null) && same(&pk, &key)
                    })
                    .collect();
                self.scan(table.id, hit, projection, filter.as_ref())?
            }
            P::IndexScan {
                table,
                index,
                lo,
                hi,
                projection,
                filter,
            } => {
                let lo = self.bound(lo.as_ref())?;
                let hi = self.bound(hi.as_ref())?;
                let mut rows = self.tables.get(&table.id).cloned().unwrap_or_default();
                let key = |r: &Vec<Datum>| -> Vec<Datum> {
                    index.columns.iter().map(|&i| r[i].clone()).collect()
                };
                rows.sort_by(|a, b| {
                    key(a)
                        .iter()
                        .zip(key(b).iter())
                        .map(|(x, y)| order(x, y, false, false))
                        .find(|o| *o != Ordering::Equal)
                        .unwrap_or(Ordering::Equal)
                });
                // A bound compares the key's prefix; a null in it is outside every bound.
                let within = |r: &Vec<Datum>, b: &Option<(Vec<Datum>, bool)>, low: bool| match b {
                    None => true,
                    Some((vals, inclusive)) => {
                        let k = key(r);
                        if k[..vals.len()].iter().chain(vals).any(Datum::is_null) {
                            return false;
                        }
                        let o = k[..vals.len()]
                            .iter()
                            .zip(vals)
                            .map(|(x, y)| ops::cmp(x, y))
                            .find(|o| *o != Ordering::Equal)
                            .unwrap_or(Ordering::Equal);
                        match (o, low) {
                            (Ordering::Equal, _) => *inclusive,
                            (Ordering::Greater, true) | (Ordering::Less, false) => true,
                            _ => false,
                        }
                    }
                };
                let rows = rows
                    .into_iter()
                    .filter(|r| within(r, &lo, true) && within(r, &hi, false))
                    .collect();
                self.scan(table.id, rows, projection, filter.as_ref())?
            }
            P::Filter { input, predicate } => {
                let rows = self.node(input)?;
                let mut out = Vec::new();
                for r in rows {
                    if self.keep(Some(predicate), &r)? {
                        out.push(r);
                    }
                }
                out
            }
            P::Project { input, exprs } => {
                let rows = self.node(input)?;
                rows.iter()
                    .map(|r| exprs.iter().map(|(e, _)| self.eval(e, r)).collect())
                    .collect::<Result<_>>()?
            }
            P::Sort { input, keys } => {
                let rows = self.node(input)?;
                self.sort(rows, keys)?
            }
            P::Limit {
                input,
                limit,
                offset,
            } => {
                let count = |e: &Option<Expr>, what: &str, code: SqlState| -> Result<Option<i64>> {
                    match e.as_ref().map(|e| self.eval(e, &[])).transpose()? {
                        None | Some(Datum::Null) => Ok(None),
                        Some(Datum::Int8(n)) if n < 0 => {
                            Err(ExecError::new(code, format!("{what} must not be negative")).into())
                        }
                        Some(Datum::Int8(n)) => Ok(Some(n)),
                        Some(d) => Err(ExecError::unsupported(format!("{what} of {d:?}")).into()),
                    }
                };
                let limit = count(limit, "LIMIT", SqlState::InvalidRowCountInLimitClause)?;
                let offset = count(
                    offset,
                    "OFFSET",
                    SqlState::InvalidRowCountInResultOffsetClause,
                )?;
                let rows = self.node(input)?;
                let skip = usize::try_from(offset.unwrap_or(0)).unwrap_or(usize::MAX);
                let take = limit.map_or(usize::MAX, |l| usize::try_from(l).unwrap_or(usize::MAX));
                rows.into_iter().skip(skip).take(take).collect()
            }
            P::HashAggregate {
                input,
                group_by,
                aggs,
            } => {
                let rows = self.node(input)?;
                self.aggregate(input, rows, group_by, aggs)?
            }
            P::NestedLoopJoin {
                left,
                right,
                kind,
                predicate,
            } => {
                let r = self.node(right)?;
                let width = right.schema()?.len();
                let l = self.node(left)?;
                self.join(l, &r, width, *kind, |me, row| {
                    me.keep(predicate.as_ref(), row)
                })?
            }
            P::HashJoin {
                left,
                right,
                kind,
                keys,
                residual,
            } => {
                let r = self.node(right)?;
                let width = right.schema()?.len();
                let lw = left.schema()?.len();
                let l = self.node(left)?;
                self.join(l, &r, width, *kind, |me, row| {
                    for (lk, rk) in keys {
                        let a = me.eval(lk, &row[..lw])?;
                        let b = me.eval(rk, &row[lw..])?;
                        if a.is_null() || b.is_null() || ops::cmp(&a, &b) != Ordering::Equal {
                            return Ok(false);
                        }
                    }
                    me.keep(residual.as_ref(), row)
                })?
            }
            P::Insert {
                table,
                source,
                returning,
                ..
            } => self.insert(table, source, returning)?,
            P::Update {
                table,
                assignments,
                source,
                returning,
            } => self.update(table, assignments, source, returning)?,
            P::Delete {
                table,
                source,
                returning,
            } => self.delete(table, source, returning)?,
            other => {
                return Err(ExecError::unsupported(format!(
                    "the reference evaluator on {other:?}"
                ))
                .into());
            }
        })
    }

    fn sort(&self, rows: Vec<Vec<Datum>>, keys: &[SortKey]) -> Result<Vec<Vec<Datum>>> {
        let mut keyed: Vec<(Vec<Datum>, Vec<Datum>)> = rows
            .into_iter()
            .map(|r| {
                let k = keys
                    .iter()
                    .map(|k| self.eval(&k.expr, &r))
                    .collect::<Result<_>>()?;
                Ok((k, r))
            })
            .collect::<Result<_>>()?;
        keyed.sort_by(|(a, _), (b, _)| {
            keys.iter()
                .zip(a.iter().zip(b))
                .map(|(k, (x, y))| order(x, y, k.descending, k.nulls_first))
                .find(|o| *o != Ordering::Equal)
                .unwrap_or(Ordering::Equal)
        });
        Ok(keyed.into_iter().map(|(_, r)| r).collect())
    }

    fn join(
        &self,
        left: Vec<Vec<Datum>>,
        right: &[Vec<Datum>],
        width: usize,
        kind: JoinKind,
        mut matches: impl FnMut(&Self, &[Datum]) -> Result<bool>,
    ) -> Result<Vec<Vec<Datum>>> {
        let mut out = Vec::new();
        for l in left {
            let mut hit = false;
            for r in right {
                let row: Vec<Datum> = l.iter().chain(r).cloned().collect();
                if matches(self, &row)? {
                    hit = true;
                    match kind {
                        JoinKind::Inner | JoinKind::Left => out.push(row),
                        JoinKind::Semi | JoinKind::Anti => break,
                    }
                }
            }
            match kind {
                JoinKind::Left if !hit => {
                    out.push(
                        l.into_iter()
                            .chain((0..width).map(|_| Datum::Null))
                            .collect(),
                    );
                }
                JoinKind::Semi if hit => out.push(l),
                JoinKind::Anti if !hit => out.push(l),
                _ => {}
            }
        }
        Ok(out)
    }
}
