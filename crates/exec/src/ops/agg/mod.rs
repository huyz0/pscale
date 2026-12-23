//! `GROUP BY`, aggregates and `DISTINCT`: Postgres's `HashAggregate`.
//! Every input batch is hashed a column at a time, each live row probed
//! into the group table, new groups' keys appended to the key columns in
//! one go, then each aggregate's state updated over the batch's group
//! numbers. Output is the groups in the order first seen (Postgres's hash
//! order differs; SQL promises none). A plain aggregate has one group and
//! gives one row even over no input. Memory is held against the budget
//! (`53200` when it runs out).

mod accum;
mod distinct;
#[cfg(test)]
mod distinct_tests;
mod gather;
mod jsons;
mod ordered;
mod pick;
mod reserve;
mod single;
mod spans;
mod spread;
mod state;
#[cfg(test)]
mod state_tests;
mod table;

use std::sync::Arc;

use std::borrow::Cow;

use super::{BoxedOp, Context, OUT_ROWS, Operator, hash};
use crate::batch::{Batch, Column, Sel, Values};
use crate::error::{ExecError, Result};
use crate::eval::{Val, broadcast, eval, filter};
use crate::expr::{AggExpr, Expr};
use crate::memory::{MemoryBudget, Reservation};
use crate::types::Schema;
use distinct::Distinct;
use gather::Gathered;
use state::State;
use table::GroupTable;

/// The hash aggregate operator.
pub struct HashAggregate {
    input: BoxedOp,
    group_by: Vec<Expr>,
    aggs: Vec<AggExpr>,
    schema: Arc<Schema>,
    states: Vec<State>,
    /// Per aggregate, the values seen when it is `DISTINCT`.
    distinct: Vec<Option<Distinct>>,
    /// Per aggregate, its rows when it needs them all.
    gathered: Vec<Option<Gathered>>,
    /// The rows a `DISTINCT` aggregate keeps.
    kept: Vec<u32>,
    /// One row per group: its key as first seen.
    keys: Vec<Column>,
    table: GroupTable,
    /// Bits of the hash kept: all but in tests that force collisions.
    hash_mask: u64,
    reservation: Reservation,
    budget: MemoryBudget,
    rows: Vec<u32>,
    hashes: Vec<u64>,
    gid: Vec<u32>,
    new_rows: Vec<u32>,
    passed: Vec<u32>,
    range: Vec<u32>,
    absorbed: bool,
    at: usize,
}

impl HashAggregate {
    /// Groups `input` by `group_by` and computes `aggs`; `schema` is the
    /// node's output.
    pub fn new(
        input: BoxedOp,
        group_by: Vec<Expr>,
        aggs: Vec<AggExpr>,
        schema: impl Into<Arc<Schema>>,
        budget: &MemoryBudget,
    ) -> Result<HashAggregate> {
        let schema = schema.into();
        let in_schema = Arc::clone(input.schema());
        let mut states = Vec::with_capacity(aggs.len());
        let mut distinct = Vec::with_capacity(aggs.len());
        let mut gathered = Vec::with_capacity(aggs.len());
        for a in &aggs {
            let arg = a.arg.as_ref().map(|e| e.ty(&in_schema)).transpose()?;
            states.push(State::new(a.func, arg)?);
            let gathers = gather::gathers(a, arg.map(|t| t.kind));
            gathered.push(match gathers {
                true => {
                    let inputs = gather::inputs(a);
                    let types = inputs.iter().map(|e| e.ty(&in_schema));
                    let types = types.collect::<Result<Vec<_>>>()?;
                    Some(Gathered::new(a, &inputs, &types)?)
                }
                false => None,
            });
            distinct.push(match (a.distinct && !gathers, arg) {
                (true, Some(ty)) => Some(Distinct::new(ty)?),
                (true, None) => return Err(ExecError::unsupported("count(DISTINCT *)")),
                (false, _) => None,
            });
        }
        if group_by.is_empty() {
            states.iter_mut().for_each(|s| s.resize(1));
        }
        let keys = schema[..group_by.len()]
            .iter()
            .map(|f| Column::with_capacity(f.ty, 0))
            .collect::<Result<_>>()?;
        Ok(HashAggregate {
            input,
            group_by,
            aggs,
            schema,
            states,
            distinct,
            gathered,
            kept: Vec::new(),
            keys,
            table: GroupTable::default(),
            hash_mask: u64::MAX,
            reservation: budget.reservation(),
            budget: budget.clone(),
            rows: Vec::new(),
            hashes: Vec::new(),
            gid: Vec::new(),
            new_rows: Vec::new(),
            passed: Vec::new(),
            range: Vec::new(),
            absorbed: false,
            at: 0,
        })
    }

    /// Keeps only the hash bits in `mask`, so that distinct keys collide.
    #[cfg(test)]
    pub(crate) fn with_hash_mask(mut self, mask: u64) -> HashAggregate {
        self.hash_mask = mask;
        self
    }

    fn groups(&self) -> usize {
        if self.group_by.is_empty() {
            1
        } else {
            self.table.len()
        }
    }

    fn absorb(&mut self, cx: &Context<'_>) -> Result<()> {
        let mut b = Batch::empty();
        while self.input.next(cx, &mut b)? {
            let sel = b.live();
            self.rows.clear();
            sel.for_each(|i| self.rows.push(i as u32));
            self.gid.clear();
            self.gid.resize(b.len, 0);
            if !self.group_by.is_empty() {
                self.group(&b, cx)?;
            }
            let groups = self.groups();
            for (((a, s), d), all) in self
                .aggs
                .iter()
                .zip(&mut self.states)
                .zip(&mut self.distinct)
                .zip(&mut self.gathered)
            {
                // The argument is evaluated only on rows that pass FILTER,
                // as Postgres does: elsewhere it may raise.
                let (rows, at) = match &a.filter {
                    Some(f) => {
                        filter(f, &b, sel, &cx.env, &mut self.passed)?;
                        (&self.passed, Sel::Some(&self.passed))
                    }
                    None => (&self.rows, sel),
                };
                if let Some(all) = all {
                    let inputs = gather::inputs(a);
                    let mut columns = Vec::with_capacity(inputs.len());
                    for (i, e) in inputs.into_iter().enumerate() {
                        columns.push(match eval(e, &b, at, &cx.env)? {
                            Val::Col(c) => Some(c),
                            v if all.keeps_once(i, &v) => None,
                            Val::Const(d, ty) => {
                                Some(Cow::Owned(broadcast(&d, ty, b.len, at, cx.env.budget)?))
                            }
                        });
                    }
                    let columns: Vec<_> = columns.iter().map(Option::as_deref).collect();
                    let reservation = &mut self.reservation;
                    all.add(&columns, rows, &self.gid, &mut |n| reservation.grow(n))?;
                    continue;
                }
                let column = |e: &Expr| {
                    Ok(match eval(e, &b, at, &cx.env)? {
                        Val::Col(c) => c,
                        Val::Const(d, ty) => {
                            Cow::Owned(broadcast(&d, ty, b.len, at, cx.env.budget)?)
                        }
                    })
                };
                let arg = a.arg.as_ref().map(column).transpose()?;
                let second = a.second.as_ref().map(column).transpose()?;
                let strings = arg.as_deref().map_or(0, |c| match &c.values {
                    Values::Bytes { data, .. } => data.len(),
                    _ => 0,
                });
                let reservation = &mut self.reservation;
                let rows = match (d, arg.as_deref()) {
                    (Some(d), Some(c)) => {
                        d.keep_new(
                            self.hash_mask,
                            c,
                            rows,
                            &self.gid,
                            &mut self.kept,
                            &mut |n| reservation.grow(n),
                        )?;
                        &self.kept
                    }
                    _ => rows,
                };
                s.reserve(groups, strings, rows.len(), &mut |n| reservation.grow(n))?;
                s.resize(groups);
                s.update(arg.as_deref(), second.as_deref(), rows, &self.gid)?;
            }
            self.settle()?;
        }
        let groups = self.groups();
        for (all, s) in self.gathered.iter_mut().zip(&mut self.states) {
            let Some(all) = all else { continue };
            let reservation = &mut self.reservation;
            all.seal(groups, &mut |n| reservation.grow(n))?;
            all.fold(s, groups, &mut |n| reservation.grow(n))?;
        }
        self.settle()
    }

    /// Reserves what is held, no more.
    fn settle(&mut self) -> Result<()> {
        let gathered = self.gathered.iter().flatten().map(Gathered::bytes);
        let distinct = self.distinct.iter().flatten().map(Distinct::bytes);
        let held = self.table.bytes()
            + self.keys.iter().map(Column::heap_bytes).sum::<usize>()
            + self.states.iter().map(State::bytes).sum::<usize>()
            + gathered.chain(distinct).sum::<usize>();
        self.reservation.resize(held)
    }

    /// Finds or makes the group of every live row of `b`.
    fn group(&mut self, b: &Batch, cx: &Context<'_>) -> Result<()> {
        let sel = b.live();
        let cols = self
            .group_by
            .iter()
            .map(|e| {
                Ok(match eval(e, b, sel, &cx.env)? {
                    Val::Col(c) => c,
                    Val::Const(d, ty) => Cow::Owned(broadcast(&d, ty, b.len, sel, cx.env.budget)?),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // Room for every row to be a new group, charged before it is taken.
        let reservation = &mut self.reservation;
        self.table
            .reserve(self.table.len() + self.rows.len(), |n| reservation.grow(n))?;
        for (k, c) in self.keys.iter_mut().zip(&cols) {
            k.reserve_for(c, Sel::Some(&self.rows), |n| reservation.grow(n))?;
        }
        self.hashes.clear();
        self.hashes.resize(self.rows.len(), 0);
        for c in &cols {
            hash::hash_column(c, &self.rows, &mut self.hashes);
        }
        let committed = self.table.len();
        self.new_rows.clear();
        let (keys, new_rows) = (&self.keys, &mut self.new_rows);
        for (&r, &h) in self.rows.iter().zip(&self.hashes) {
            let r = r as usize;
            let (g, new) = self
                .table
                .find_or_insert(hash::finish(h) & self.hash_mask, |g| {
                    let g = g as usize;
                    if g < committed {
                        cols.iter().zip(keys).all(|(c, k)| hash::eq_at(c, r, k, g))
                    } else {
                        let j = new_rows[g - committed] as usize;
                        cols.iter().all(|c| hash::eq_at(c, r, c, j))
                    }
                });
            if new {
                new_rows.push(r as u32);
            }
            self.gid[r] = g;
        }
        for (k, c) in self.keys.iter_mut().zip(&cols) {
            k.extend_from(c, Sel::Some(&self.new_rows))?;
        }
        Ok(())
    }
}

impl Operator for HashAggregate {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if !self.absorbed {
            self.absorb(cx)?;
            self.absorbed = true;
        }
        let total = self.groups();
        if self.at >= total {
            return Ok(false);
        }
        let to = (self.at + OUT_ROWS).min(total);
        self.range.clear();
        self.range.extend(self.at as u32..to as u32);
        let columns: Vec<Column> = self.keys.iter().map(|k| k.gather(&self.range)).collect();
        let n_keys = columns.len();
        // Direct arguments are of the group: its keys are all they may read.
        let keyed = Batch::new(columns, to - self.at);
        let direct = |a: &AggExpr| {
            let args = a.direct.iter().map(|e| {
                let all = keyed.live();
                eval(e, &keyed, all, &cx.env)?.into_column(keyed.len, all, &cx.env)
            });
            args.collect::<Result<Vec<_>>>()
        };
        let mut results = Vec::with_capacity(self.states.len());
        for (i, s) in self.states.iter().enumerate() {
            let ty = self.schema[n_keys + i].ty;
            let all = self.gathered[i].as_ref();
            let direct = direct(&self.aggs[i])?;
            let whole = all.map(|g| g.finish(self.at, to, &direct, ty, &cx.env, &self.budget));
            results.push(match whole.transpose()?.flatten() {
                Some(c) => c,
                None => s.finish(self.at, to, ty)?,
            });
        }
        let mut columns = keyed.columns;
        columns.append(&mut results);
        *out = Batch::new(columns, to - self.at);
        self.at = to;
        Ok(true)
    }
}
