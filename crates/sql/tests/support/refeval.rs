//! The reference evaluator: runs the executor's plans a row at a time, written for clarity.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use pscale_exec::expr::Expr;
use pscale_exec::plan::{JoinKind, KeyBound, KeyPart, PhysicalPlan as P};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::ops;
use pscale_exec::types::Datum;
use pscale_exec::types::array::ArrayRef;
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
pub use agg::NOW;
#[path = "refeval_dml.rs"]
mod dml;
#[path = "refeval_lazy.rs"]
mod lazy;
use lazy::RefLazy;
pub use lazy::run;
#[path = "refeval_records.rs"]
mod records;
#[path = "refeval_search.rs"]
mod search;
#[path = "refeval_sets.rs"]
mod sets;
#[path = "refeval_window.rs"]
mod window;

/// Tables by id, each its rows in key order.
pub type Tables = BTreeMap<u64, Vec<Vec<Datum>>>;

struct Eval<'a, 't> {
    env: Env<'a>,
    tables: &'t mut Tables,
    lazy: &'a RefLazy<'a>,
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
        rows: Vec<Vec<Datum>>,
        projection: &[usize],
        filter: Option<&Expr>,
    ) -> Result<Vec<Vec<Datum>>> {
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
                self.scan(rows, projection, filter.as_ref())?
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
                self.scan(hit, projection, filter.as_ref())?
            }
            P::IndexProbe {
                table,
                index,
                key,
                backward,
                ordered,
                projection,
                filter,
            } => {
                let mut rows = self.tables.get(&table.id).cloned().unwrap_or_default();
                let mut wanted = Vec::new();
                for part in key {
                    let mut values = Vec::new();
                    for e in part.exprs() {
                        match (part, self.eval(e, &[])?) {
                            (KeyPart::Array(_), Datum::Array(a)) => {
                                values.extend(ArrayRef::new(&a).expect("an array").datums());
                            }
                            (_, v) => values.push(v),
                        }
                    }
                    wanted.push(values);
                }
                let one = |r: &[Datum], c: usize, of: &[Datum]| {
                    let v = &r[index.columns[c]];
                    of.iter()
                        .any(|w| !w.is_null() && !v.is_null() && ops::cmp(v, w).is_eq())
                };
                rows.retain(|r| wanted.iter().enumerate().all(|(c, of)| one(r, c, of)));
                // Nobody may rely on another order.
                let by = |o: Ordering| if *ordered { o } else { Ordering::Equal };
                rows.sort_by(|a, b| {
                    let columns = index.columns.iter();
                    let mut each = columns.map(|&i| order(&a[i], &b[i], false, false));
                    by(each.find(|o| o.is_ne()).unwrap_or(Ordering::Equal))
                });
                if *backward {
                    rows.reverse();
                }
                self.scan(rows, projection, filter.as_ref())?
            }
            P::IndexScan {
                table,
                index,
                lo,
                hi,
                not_null,
                backward,
                ordered,
                projection,
                filter,
            } => {
                let after = hi.as_ref().map_or(0, |b| b.values.len());
                let lo = self.bound(lo.as_ref())?;
                let hi = self.bound(hi.as_ref())?;
                let mut rows = self.tables.get(&table.id).cloned().unwrap_or_default();
                let key = |r: &Vec<Datum>| -> Vec<Datum> {
                    index.columns.iter().map(|&i| r[i].clone()).collect()
                };
                if *ordered {
                    rows.sort_by(|a, b| {
                        key(a)
                            .iter()
                            .zip(key(b).iter())
                            .map(|(x, y)| order(x, y, false, false))
                            .find(|o| *o != Ordering::Equal)
                            .unwrap_or(Ordering::Equal)
                    });
                }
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
                let is_null = |r: &Vec<Datum>| r[index.columns[after]].is_null();
                let mut rows: Vec<_> = rows
                    .into_iter()
                    .filter(|r| within(r, &lo, true) && within(r, &hi, false))
                    .filter(|r| !*not_null || !is_null(r))
                    .collect();
                if *backward {
                    rows.reverse();
                }
                self.scan(rows, projection, filter.as_ref())?
            }
            P::Keyed { input, .. } => self.node(input)?,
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
            P::First { input, on } => {
                let mut rows = self.node(input)?;
                rows.dedup_by(|b, a| on.iter().all(|&i| same(&a[i..=i], &b[i..=i])));
                rows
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
                let (lw, width) = (left.schema()?.len(), right.schema()?.len());
                let l = self.node(left)?;
                self.join(l, &r, (lw, width), *kind, |me, row| {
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
                self.join(l, &r, (lw, width), *kind, |me, row| {
                    for (lk, rk) in keys {
                        let a = me.eval(lk, &row[..lw])?;
                        let b = me.eval(rk, &row[lw..])?;
                        let null = a.is_null() || b.is_null();
                        if null || ops::cmp(&a, &b) != Ordering::Equal {
                            return Ok(null && *kind == JoinKind::NotIn);
                        }
                    }
                    me.keep(residual.as_ref(), row)
                })?
            }
            P::Insert {
                table,
                source,
                returning,
                conflict,
                ..
            } => self.insert(table, source, returning, conflict.as_deref())?,
            P::Update {
                table,
                assignments,
                source,
                returning,
                check: None,
                joined,
                merge,
            } => match (merge, joined) {
                (Some(m), Some(j)) => {
                    let said = table.columns.len() + j.columns.len() - 1;
                    self.merge(table, (&m.actions, said), assignments, source, returning)?
                }
                _ => self.update((table, joined.is_some()), assignments, source, returning)?,
            },
            P::Delete {
                table,
                source,
                returning,
                joined,
            } => self.delete((table, joined.is_some()), source, returning)?,
            P::Window { .. } => self.window(p)?,
            P::Expand { .. } => self.expand(p)?,
            // Nobody else locks or changes the rows.
            P::LockRows { input, .. } => self.node(input)?,
            P::Common { index, .. } => self.lazy.rows(*index)?,
            P::Lateral {
                input,
                index,
                args,
                outer,
                schema,
            } => {
                let mut out = Vec::new();
                for row in self.node(input)? {
                    let args = args.iter().map(|(e, _)| self.eval(e, &row));
                    let args = args.collect::<Result<_>>()?;
                    let mut right = self.lazy.subquery(*index, args)?;
                    if right.is_empty() && *outer {
                        right.push(vec![Datum::Null; schema.len()]);
                    }
                    out.extend(right.into_iter().map(|r| [row.clone(), r].concat()));
                }
                out
            }
            P::Append { inputs, .. } => {
                let mut out = Vec::new();
                for i in inputs {
                    out.extend(self.node(i)?);
                }
                out
            }
            other => panic!("the reference evaluator on {other:?}"),
        })
    }

    fn join(
        &self,
        left: Vec<Vec<Datum>>,
        right: &[Vec<Datum>],
        (wide, width): (usize, usize),
        kind: JoinKind,
        mut matches: impl FnMut(&Self, &[Datum]) -> Result<bool>,
    ) -> Result<Vec<Vec<Datum>>> {
        let mut out = Vec::new();
        let mut met = vec![false; right.len()];
        for l in left {
            let mut hit = false;
            for (n, r) in right.iter().enumerate() {
                let row: Vec<Datum> = l.iter().chain(r).cloned().collect();
                if matches(self, &row)? {
                    (hit, met[n]) = (true, true);
                    match kind {
                        JoinKind::Inner | JoinKind::Left | JoinKind::Full => out.push(row),
                        _ => break,
                    }
                }
            }
            match kind {
                JoinKind::Left | JoinKind::Full if !hit => {
                    out.push(
                        l.into_iter()
                            .chain((0..width).map(|_| Datum::Null))
                            .collect(),
                    );
                }
                JoinKind::Semi if hit => out.push(l),
                JoinKind::Anti | JoinKind::NotIn if !hit => out.push(l),
                _ => {}
            }
        }
        if kind == JoinKind::Full {
            let nulls = || (0..wide).map(|_| Datum::Null);
            let alone = right.iter().zip(met).filter(|(_, met)| !met);
            out.extend(alone.map(|(r, _)| nulls().chain(r.iter().cloned()).collect()));
        }
        Ok(out)
    }
}
