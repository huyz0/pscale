//! Streaming operators: `VALUES`, filter and projection. None keeps rows; each reuses the caller's batch.

use std::sync::Arc;

use super::prefix::{Stop, first_failure};
use super::{BoxedOp, Context, Cut, Known, OUT_ROWS, Operator, Part};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::{Val, eval, per_row, qual};
use crate::expr::Expr;
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Schema};

/// Empties `c` for refilling, keeping its buffers.
pub(super) fn reset(c: &mut Column) {
    c.values.clear();
    if let crate::batch::Values::Bytes { offsets, .. } = &mut c.values
        && offsets.is_empty()
    {
        offsets.push(0);
    }
    // An emptied bitmap is kept for its buffer: it reads as all valid.
    if let Some(b) = &mut c.validity {
        b.clear();
    }
}

/// Fills `out` with the rows of `sel` where `f` is true. When a row fails,
/// `out` gets the rows before it and its error goes to `pending`, raised
/// only if more rows are asked for. Rows whose values do not fit in the
/// query's memory together are tested in pieces. An `f` that acts is computed once for each row.
pub(super) fn filter_or_defer(
    f: &Expr,
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<u32>,
    pending: &mut Option<ExecError>,
) -> Result<()> {
    if f.acts() {
        out.clear();
        let mut one = Vec::new();
        sel.for_each(|i| {
            if pending.is_none() {
                match qual(f, batch, Sel::Some(&[i as u32]), env, &mut one) {
                    Ok(()) => out.extend_from_slice(&one),
                    Err(e) => *pending = Some(e),
                }
            }
        });
        return Ok(());
    }
    if let Err(e) = qual(f, batch, sel, env, out) {
        let mut scratch = Vec::new();
        let (rows, stop) = first_failure(sel, e, |s| qual(f, batch, s, env, &mut scratch));
        qual(f, batch, Sel::Some(&rows), env, out)?;
        match stop {
            Stop::Row(e) => *pending = Some(e),
            Stop::Memory(_) => {
                let mut rest = Vec::with_capacity(sel.len());
                sel.for_each(|i| rest.push(i as u32));
                for piece in rest[rows.len()..].chunks(rows.len().max(1)) {
                    if pending.is_none() {
                        filter_or_defer(f, batch, Sel::Some(piece), env, &mut scratch, pending)?;
                        out.extend_from_slice(&scratch);
                    }
                }
            }
        }
    }
    Ok(())
}

/// `VALUES (..), (..)`: constant rows, evaluated when first read.
pub struct ValuesOp {
    schema: Arc<Schema>,
    rows: Vec<Vec<Expr>>,
    at: usize,
    /// The rows of a batch: one where an expression acts, as in [`Project`].
    piece: usize,
}

impl ValuesOp {
    /// Rows of expressions over no input.
    pub fn new(schema: impl Into<Arc<Schema>>, rows: Vec<Vec<Expr>>) -> ValuesOp {
        let acts = rows.iter().flatten().any(Expr::acts);
        ValuesOp {
            schema: schema.into(),
            rows,
            at: 0,
            piece: if acts { 1 } else { OUT_ROWS },
        }
    }
}

impl Operator for ValuesOp {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn rest(&mut self) {}

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if self.at >= self.rows.len() {
            return Ok(false);
        }
        let end = (self.at + self.piece).min(self.rows.len());
        let mut cols: Vec<Column> = self
            .schema
            .iter()
            .map(|f| Column::with_capacity(f.ty, end - self.at))
            .collect::<Result<_>>()?;
        for row in &self.rows[self.at..end] {
            for (c, e) in cols.iter_mut().zip(row) {
                c.push(&eval_row(e, &[], &cx.env)?)?;
            }
        }
        *out = Batch::new(cols, end - self.at);
        self.at = end;
        Ok(true)
    }
}

/// Moves the columns at `picks` from `from` into `out` (swapping buffers,
/// so `from` gets `out`'s old ones back to refill), cloning a column
/// picked twice.
pub(super) fn place(out: &mut Batch, from: &mut [Column], picks: &[usize], n: usize) -> Result<()> {
    out.columns.truncate(picks.len());
    for (k, &i) in picks.iter().enumerate() {
        let twice = picks[..k].contains(&i);
        if twice {
            let c = out.columns[picks[..k].iter().position(|&p| p == i).unwrap_or(0)].clone();
            set(out, k, c);
        } else if k < out.columns.len() && out.columns[k].ty.kind == from[i].ty.kind {
            std::mem::swap(&mut out.columns[k], &mut from[i]);
        } else {
            let fresh = Column::with_capacity(from[i].ty, OUT_ROWS)?;
            let c = std::mem::replace(&mut from[i], fresh);
            set(out, k, c);
        }
    }
    out.len = n;
    Ok(())
}

fn set(out: &mut Batch, k: usize, c: Column) {
    if k < out.columns.len() {
        out.columns[k] = c;
    } else {
        out.columns.push(c);
    }
}

/// `WHERE`: narrows the batch's selection to the rows where the predicate
/// is true.
pub struct Filter {
    input: BoxedOp,
    /// The conjuncts that read columns, tested on each row.
    predicate: Option<Expr>,
    /// The conjuncts over no column, evaluated once before the input.
    gate: Vec<Expr>,
    /// Whether the gate held, once evaluated.
    open: Option<bool>,
    sel: Vec<u32>,
    pending: Option<ExecError>,
}

impl Filter {
    /// Rows of `input` where `predicate` is true. Its conjuncts over no
    /// column are evaluated once, before the input is read, as Postgres's
    /// gating `Result` evaluates pseudoconstant quals: their error is
    /// raised even over an empty input, and a false one reads nothing.
    pub fn new(input: BoxedOp, predicate: Expr) -> Filter {
        let (gate, predicate) = super::gate::split(predicate);
        Filter {
            input,
            predicate,
            gate,
            open: None,
            sel: Vec::new(),
            pending: None,
        }
    }
}

impl Operator for Filter {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        let open = match self.open {
            Some(open) => open,
            None => {
                let mut open = true;
                for g in &self.gate {
                    // Like ExecQual: stop at the first false or null.
                    if eval_row(g, &[], &cx.env)? != Datum::Bool(true) {
                        open = false;
                        break;
                    }
                }
                *self.open.insert(open)
            }
        };
        if !open {
            return Ok(false);
        }
        let Some(predicate) = &self.predicate else {
            return self.input.next(cx, out);
        };
        if !self.input.next(cx, out)? {
            return Ok(false);
        }
        filter_or_defer(
            predicate,
            out,
            out.live(),
            &cx.env,
            &mut self.sel,
            &mut self.pending,
        )?;
        let s = std::mem::take(&mut self.sel);
        self.sel = out.sel.replace(s).unwrap_or_default();
        Ok(true)
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        if self.open != Some(true) || !self.predicate.iter().all(|p| known.allows(p)) {
            return None;
        }
        Some(Box::new(Filter {
            input: self.input.fork(known)?,
            predicate: self.predicate.clone(),
            gate: Vec::new(),
            open: self.open,
            sel: Vec::new(),
            pending: None,
        }))
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        self.input.split()
    }

    fn feed(&mut self, part: Part) {
        self.input.feed(part);
    }
}

/// The select list: one column per expression over the input's columns.
pub struct Project {
    input: BoxedOp,
    exprs: Vec<Expr>,
    schema: Arc<Schema>,
    batch: Batch,
    /// Per output column: the input column it moves, or `usize::MAX` for
    /// a computed one.
    picks: Vec<usize>,
    /// Per output column: whether its input column is picked again, so it
    /// is cloned rather than moved.
    shared: Vec<bool>,
    /// Computed columns, refilled per batch.
    computed: Vec<Option<Column>>,
    /// An error held back until more rows are asked for.
    pending: Option<ExecError>,
    /// Rows of `batch` still to compute, `piece` at a time, where they did
    /// not fit in the query's memory together.
    rest: Vec<u32>,
    piece: usize,
    /// The expressions computed together, row by row: with several calls
    /// that draw random numbers, the order they draw in is the rows'.
    together: Vec<usize>,
    /// Whether one of them acts: then each row is a batch, computed once, in the list's order,
    /// so that nothing is done for a row that a `LIMIT` above does not ask for.
    acts: bool,
}

impl Project {
    /// `exprs` over `input`'s columns.
    pub fn new(input: BoxedOp, exprs: Vec<Expr>, schema: impl Into<Arc<Schema>>) -> Project {
        let picks: Vec<usize> = exprs
            .iter()
            .map(|e| match e {
                Expr::Column(i) => *i,
                _ => usize::MAX,
            })
            .collect();
        let shared = picks
            .iter()
            .map(|&i| i != usize::MAX && picks.iter().filter(|&&p| p == i).count() > 1)
            .collect();
        let calls: Vec<usize> = exprs.iter().map(Expr::volatile_calls).collect();
        let acts = exprs.iter().any(Expr::acts);
        let together = if acts {
            (0..picks.len())
                .filter(|&k| picks[k] == usize::MAX)
                .collect()
        } else if calls.iter().sum::<usize>() > 1 {
            (0..calls.len()).filter(|&k| calls[k] > 0).collect()
        } else {
            Vec::new()
        };
        Project {
            together,
            acts,
            computed: Vec::with_capacity(exprs.len()),
            input,
            exprs,
            schema: schema.into(),
            batch: Batch::empty(),
            picks,
            shared,
            pending: None,
            rest: Vec::new(),
            piece: 0,
        }
    }
}

impl Project {
    /// The next row alone, where an expression acts.
    fn one(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        while self.rest.is_empty() {
            if !self.input.next(cx, &mut self.batch)? {
                return Ok(false);
            }
            let rest = &mut self.rest;
            self.batch.live().for_each(|i| rest.push(i as u32));
            rest.reverse();
        }
        let row: Vec<u32> = self.rest.pop().into_iter().collect();
        let columns = self.batch.columns.iter().map(|c| c.gather(&row));
        let row = Batch::new(columns.collect(), 1);
        let exprs = (&self.exprs[..], &self.together[..]);
        compute(exprs, &row, Sel::All(1), &cx.env, &mut self.computed)?;
        let columns = self.computed.drain(..).zip(&self.picks);
        let columns = columns.map(|(c, &i)| c.unwrap_or_else(|| row.columns[i].clone()));
        *out = Batch::new(columns.collect(), 1);
        Ok(true)
    }
}

impl Operator for Project {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn bound(&mut self, rows: u64) {
        self.input.bound(rows);
    }

    fn cut(&mut self, mut cut: Cut) {
        // An expression could fail on a row that is not wanted, and has to.
        if self.exprs.iter().all(|e| matches!(e, Expr::Column(_))) {
            cut.column = self.picks[cut.column];
            self.input.cut(cut);
        }
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        // The batch handed out before is not read again: what it holds is
        // free for this one.
        for c in &mut out.columns {
            if c.charge.is_some() {
                *c = Column::with_capacity(c.ty, 0)?;
            }
        }
        if self.acts {
            return self.one(cx, out);
        }
        if !self.rest.is_empty() {
            let rest = self.rest.split_off(self.piece.min(self.rest.len()));
            self.batch.sel = Some(std::mem::replace(&mut self.rest, rest));
        } else if !self.input.next(cx, &mut self.batch)? {
            return Ok(false);
        }
        let n = self.batch.len;
        // Plain column references move (or, read twice, clone); the rest
        // evaluate over the live rows, all before any column moves.
        let (exprs, batch, env) = ((&self.exprs[..], &self.together[..]), &self.batch, &cx.env);
        if let Err(e) = compute(exprs, batch, batch.live(), env, &mut self.computed) {
            // The columns before the one that failed hold their memory.
            self.computed.clear();
            let mut scratch = Vec::new();
            let (mut rows, stop) = first_failure(batch.live(), e, |s| {
                compute(exprs, batch, s, env, &mut scratch)
            });
            scratch.clear();
            match stop {
                Stop::Row(e) => {
                    self.pending = Some(e);
                    self.rest.clear();
                }
                Stop::Memory(_) => {
                    // Half of what fits, so that the operators above have
                    // room too.
                    self.piece = rows.len().div_ceil(2).max(1);
                    let mut rest = Vec::with_capacity(batch.rows());
                    batch.live().for_each(|i| rest.push(i as u32));
                    rows = rest.drain(..self.piece.min(batch.rows())).collect();
                    rest.append(&mut self.rest);
                    self.rest = rest;
                }
            }
            compute(exprs, batch, Sel::Some(&rows), env, &mut self.computed)?;
            self.batch.sel = Some(rows);
        }
        // The input columns are read again for the rows that are left.
        let last = self.rest.is_empty();
        out.columns.truncate(self.exprs.len());
        for k in 0..self.exprs.len() {
            match self.computed[k].take() {
                Some(c) => set(out, k, c),
                None => {
                    let i = self.picks[k];
                    if self.shared[k] || !last {
                        let c = self.batch.columns[i].clone();
                        set(out, k, c);
                    } else if k < out.columns.len()
                        && out.columns[k].ty.kind == self.batch.columns[i].ty.kind
                    {
                        std::mem::swap(&mut out.columns[k], &mut self.batch.columns[i]);
                    } else {
                        let c = self.batch.columns[i].clone();
                        set(out, k, c);
                    }
                }
            }
        }
        out.len = n;
        std::mem::swap(&mut out.sel, &mut self.batch.sel);
        Ok(true)
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        if !self.exprs.iter().all(|e| known.allows(e)) {
            return None;
        }
        let input = self.input.fork(known)?;
        let schema = Arc::clone(&self.schema);
        Some(Box::new(Project::new(input, self.exprs.clone(), schema)))
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        self.input.split()
    }

    fn feed(&mut self, part: Part) {
        self.input.feed(part);
    }
}

/// Evaluates every expression that is not a plain column over `sel`, those
/// numbered by the second list row by row.
fn compute(
    (exprs, together): (&[Expr], &[usize]),
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<Option<Column>>,
) -> Result<()> {
    out.clear();
    for (k, e) in exprs.iter().enumerate() {
        out.push(match e {
            Expr::Column(_) => None,
            _ if together.contains(&k) => None,
            _ => Some(match eval(e, batch, sel, env)? {
                Val::Col(c) => c.into_owned(),
                Val::Const(d, ty) => crate::eval::broadcast(&d, ty, batch.len, sel, env.budget)?,
            }),
        });
    }
    if !together.is_empty() {
        let each: Vec<&Expr> = together.iter().map(|&k| &exprs[k]).collect();
        for (k, c) in together.iter().zip(per_row(&each, batch, sel, env)?) {
            out[*k] = Some(c);
        }
    }
    Ok(())
}
