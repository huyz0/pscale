//! Streaming operators: `VALUES`, filter and projection. None keeps rows; each reuses the caller's batch.

use std::sync::Arc;

use super::prefix::first_failure;
use super::{BoxedOp, Context, OUT_ROWS, Operator};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::{Val, eval, qual};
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
/// only if more rows are asked for.
pub(super) fn filter_or_defer(
    f: &Expr,
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<u32>,
    pending: &mut Option<ExecError>,
) -> Result<()> {
    if let Err(e) = qual(f, batch, sel, env, out) {
        let mut scratch = Vec::new();
        let (rows, e) = first_failure(sel, e, |s| qual(f, batch, s, env, &mut scratch));
        qual(f, batch, Sel::Some(&rows), env, out)?;
        *pending = Some(e);
    }
    Ok(())
}

/// `VALUES (..), (..)`: constant rows, evaluated when first read.
pub struct ValuesOp {
    schema: Arc<Schema>,
    rows: Vec<Vec<Expr>>,
    at: usize,
}

impl ValuesOp {
    /// Rows of expressions over no input.
    pub fn new(schema: impl Into<Arc<Schema>>, rows: Vec<Vec<Expr>>) -> ValuesOp {
        ValuesOp {
            schema: schema.into(),
            rows,
            at: 0,
        }
    }
}

impl Operator for ValuesOp {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if self.at >= self.rows.len() {
            return Ok(false);
        }
        let end = (self.at + OUT_ROWS).min(self.rows.len());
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
        Project {
            computed: Vec::with_capacity(exprs.len()),
            input,
            exprs,
            schema: schema.into(),
            batch: Batch::empty(),
            picks,
            shared,
            pending: None,
        }
    }
}

impl Operator for Project {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        if !self.input.next(cx, &mut self.batch)? {
            return Ok(false);
        }
        let n = self.batch.len;
        // Plain column references move (or, read twice, clone); the rest
        // evaluate over the live rows, all before any column moves.
        let (exprs, batch, env) = (&self.exprs, &self.batch, &cx.env);
        if let Err(e) = compute(exprs, batch, batch.live(), env, &mut self.computed) {
            let mut scratch = Vec::new();
            let (rows, e) = first_failure(batch.live(), e, |s| {
                compute(exprs, batch, s, env, &mut scratch)
            });
            compute(exprs, batch, Sel::Some(&rows), env, &mut self.computed)?;
            self.batch.sel = Some(rows);
            self.pending = Some(e);
        }
        out.columns.truncate(self.exprs.len());
        for k in 0..self.exprs.len() {
            match self.computed[k].take() {
                Some(c) => set(out, k, c),
                None => {
                    let i = self.picks[k];
                    if self.shared[k] {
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
}

/// Evaluates every expression that is not a plain column over `sel`.
fn compute(
    exprs: &[Expr],
    batch: &Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    out: &mut Vec<Option<Column>>,
) -> Result<()> {
    out.clear();
    for e in exprs {
        out.push(match e {
            Expr::Column(_) => None,
            _ => Some(match eval(e, batch, sel, env)? {
                Val::Col(c) => c.into_owned(),
                Val::Const(d, ty) => crate::eval::broadcast(&d, ty, batch.len)?,
            }),
        });
    }
    Ok(())
}
