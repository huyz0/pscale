//! The groups found so far: their keys, the table that finds them by hash,
//! and each aggregate's state for each.

use std::borrow::Cow;
use std::sync::Arc;

use super::distinct::Distinct;
use super::gather::{self, Gathered};
use super::state::State;
use super::table::GroupTable;
use crate::batch::{Batch, Column, Sel, Values};
use crate::error::{ExecError, Result};
use crate::eval::{Val, broadcast, eval, filter};
use crate::expr::{AggExpr, Expr};
use crate::memory::{MemoryBudget, Reservation};
use crate::ops::{Context, OUT_ROWS, hash};
use crate::types::Schema;

/// What an aggregation computes.
pub(super) struct Shape {
    pub(super) group_by: Vec<Expr>,
    pub(super) aggs: Vec<AggExpr>,
    pub(super) input: Arc<Schema>,
    /// Its output: the keys, then the aggregates.
    pub(super) schema: Arc<Schema>,
    /// Bits of the hash kept: all but in tests that force collisions.
    pub(super) hash_mask: u64,
}

/// See the module documentation.
pub(super) struct Groups {
    pub(super) shape: Arc<Shape>,
    pub(super) states: Vec<State>,
    /// Per aggregate, the values seen when it is `DISTINCT`.
    distinct: Vec<Option<Distinct>>,
    /// Per aggregate, its rows when it needs them all.
    pub(super) gathered: Vec<Option<Gathered>>,
    /// The rows a `DISTINCT` aggregate keeps.
    kept: Vec<u32>,
    /// One row per group: its key as first seen.
    pub(super) keys: Vec<Column>,
    table: GroupTable,
    reservation: Reservation,
    rows: Vec<u32>,
    hashes: Vec<u64>,
    gid: Vec<u32>,
    /// The rows of the batch taken last whose groups are new.
    pub(super) new_rows: Vec<u32>,
    passed: Vec<u32>,
}

impl Groups {
    /// None yet.
    pub(super) fn new(shape: &Arc<Shape>, budget: &MemoryBudget) -> Result<Groups> {
        let (aggs, input) = (&shape.aggs, &shape.input);
        let mut states = Vec::with_capacity(aggs.len());
        let mut distinct = Vec::with_capacity(aggs.len());
        let mut gathered = Vec::with_capacity(aggs.len());
        for a in aggs {
            let arg = a.arg.as_ref().map(|e| e.ty(input)).transpose()?;
            states.push(State::new(a.func, arg)?);
            let gathers = gather::gathers(a, arg.map(|t| t.kind));
            gathered.push(match gathers {
                true => {
                    let inputs = gather::inputs(a);
                    let types = inputs.iter().map(|e| e.ty(input));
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
        if shape.group_by.is_empty() {
            states.iter_mut().for_each(|s| s.resize(1));
        }
        let keys = shape.schema[..shape.group_by.len()]
            .iter()
            .map(|f| Column::with_capacity(f.ty, 0))
            .collect::<Result<_>>()?;
        Ok(Groups {
            shape: Arc::clone(shape),
            states,
            distinct,
            gathered,
            kept: Vec::new(),
            keys,
            table: GroupTable::default(),
            reservation: budget.reservation(),
            rows: Vec::new(),
            hashes: Vec::new(),
            gid: Vec::new(),
            new_rows: Vec::new(),
            passed: Vec::new(),
        })
    }

    pub(super) fn len(&self) -> usize {
        if self.shape.group_by.is_empty() {
            1
        } else {
            self.table.len()
        }
    }

    /// Adds the live rows of `b`.
    pub(super) fn take(&mut self, b: &Batch, cx: &Context<'_>) -> Result<()> {
        let sel = b.live();
        self.rows.clear();
        sel.for_each(|i| self.rows.push(i as u32));
        self.gid.clear();
        self.gid.resize(b.len, 0);
        if !self.shape.group_by.is_empty() {
            self.group(b, cx)?;
        }
        let groups = self.len();
        for (((a, s), d), all) in self
            .shape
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
                    filter(f, b, sel, &cx.env, &mut self.passed)?;
                    (&self.passed, Sel::Some(&self.passed))
                }
                None => (&self.rows, sel),
            };
            if let Some(all) = all {
                let inputs = gather::inputs(a);
                let mut columns = Vec::with_capacity(inputs.len());
                for (i, e) in inputs.into_iter().enumerate() {
                    columns.push(match eval(e, b, at, &cx.env)? {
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
                Ok(match eval(e, b, at, &cx.env)? {
                    Val::Col(c) => c,
                    Val::Const(d, ty) => Cow::Owned(broadcast(&d, ty, b.len, at, cx.env.budget)?),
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
                        self.shape.hash_mask,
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
        self.settle()
    }

    /// Every row was taken: computes the aggregates that need them all.
    pub(super) fn seal(&mut self) -> Result<()> {
        let groups = self.len();
        for (all, s) in self.gathered.iter_mut().zip(&mut self.states) {
            let Some(all) = all else { continue };
            let reservation = &mut self.reservation;
            all.seal(groups, &mut |n| reservation.grow(n))?;
            all.fold(s, groups, &mut |n| reservation.grow(n))?;
        }
        self.settle()
    }

    /// Adds groups `from..to` of `other`, new ones numbered in their order.
    pub(super) fn merge(&mut self, other: &Groups, from: usize, to: usize) -> Result<()> {
        for from in (from..to).step_by(OUT_ROWS) {
            let to = to.min(from + OUT_ROWS);
            self.gid.clear();
            if self.shape.group_by.is_empty() {
                self.gid.push(0);
            } else {
                self.place(other, from, to)?;
            }
            let groups = self.len();
            for (s, o) in self.states.iter_mut().zip(&other.states) {
                let reservation = &mut self.reservation;
                let strings = o.strings(from, to);
                s.reserve(groups, strings, to - from, &mut |n| reservation.grow(n))?;
                s.resize(groups);
                s.merge(o, from, &self.gid)?;
            }
            self.settle()?;
        }
        Ok(())
    }

    /// Finds or makes the group of each of `other`'s `from..to`, into `gid`.
    fn place(&mut self, other: &Groups, from: usize, to: usize) -> Result<()> {
        self.rows.clear();
        self.rows.extend(from as u32..to as u32);
        let reservation = &mut self.reservation;
        let committed = self.table.len();
        self.table
            .reserve(committed + self.rows.len(), |n| reservation.grow(n))?;
        for (k, c) in self.keys.iter_mut().zip(&other.keys) {
            k.reserve_for(c, Sel::Some(&self.rows), |n| reservation.grow(n))?;
        }
        self.new_rows.clear();
        let keys = &self.keys;
        for &r in &self.rows {
            let r = r as usize;
            let (g, new) = self.table.find_or_insert(other.table.hash(r), |g| {
                // `other` holds a key once: one just added is not this one.
                let g = g as usize;
                g < committed
                    && other
                        .keys
                        .iter()
                        .zip(keys)
                        .all(|(c, k)| hash::eq_at(c, r, k, g))
            });
            if new {
                self.new_rows.push(r as u32);
            }
            self.gid.push(g);
        }
        for (k, c) in self.keys.iter_mut().zip(&other.keys) {
            k.extend_from(c, Sel::Some(&self.new_rows))?;
        }
        Ok(())
    }

    /// Reserves what is held, no more.
    pub(super) fn settle(&mut self) -> Result<()> {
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
            .shape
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
                .find_or_insert(hash::finish(h) & self.shape.hash_mask, |g| {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::AggFunc;
    use crate::scalar::eval::Env;
    use crate::testgen::source::MemSource;
    use crate::types::{Datum, Field, SqlType};

    /// Keys told apart by two bits of their hashes: those both sides have
    /// and those only one has.
    #[test]
    fn groups_that_collide_are_added_to_their_own() {
        let int = SqlType::INT4;
        let shape = Arc::new(Shape {
            group_by: vec![Expr::Column(0)],
            aggs: vec![AggExpr::new(AggFunc::CountStar, None)],
            input: Arc::new(vec![Field::new("k", int, true)]),
            schema: Arc::new(vec![
                Field::new("k", int, true),
                Field::new("n", SqlType::INT8, false),
            ]),
            hash_mask: 3,
        });
        let budget = MemoryBudget::new(1 << 20);
        let source = MemSource::default();
        let of = |keys: std::ops::Range<i32>| {
            let mut c = Column::with_capacity(int, 0).unwrap();
            keys.clone().for_each(|k| c.push(&Datum::Int4(k)).unwrap());
            c.push(&Datum::Null).unwrap();
            let mut g = Groups::new(&shape, &budget).unwrap();
            let cx = Context {
                env: Env::default(),
                source: &source,
                interrupt: None,
            };
            g.take(&Batch::new(vec![c], keys.len() + 1), &cx).unwrap();
            g
        };
        let (mut all, more) = (of(0..60), of(40..100));
        all.merge(&more, 0, more.len()).unwrap();
        // What was reserved for the worst case was given back.
        let held = all.table.bytes() + all.keys[0].heap_bytes() + all.states[0].bytes();
        assert_eq!(all.reservation.bytes(), held);
        assert_eq!(all.len(), 101);
        let key = |g: usize| Batch::new(vec![all.keys[0].clone()], 101).row(g)[0].clone();
        // The first side's in their order, then the new ones in theirs.
        assert_eq!(
            (key(59), key(60), key(61)),
            (Datum::Int4(59), Datum::Null, Datum::Int4(60))
        );
        let n = all.states[0].finish(0, 101, SqlType::INT8).unwrap();
        let n = Batch::new(vec![n], 101);
        for g in 0..101 {
            let twice = matches!(key(g), Datum::Int4(40..60) | Datum::Null);
            assert_eq!(
                n.row(g)[0],
                Datum::Int8(1 + i64::from(twice)),
                "{:?}",
                key(g)
            );
        }
    }
}
