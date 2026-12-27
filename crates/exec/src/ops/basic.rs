//! Streaming operators: `VALUES` and filter, and what other operators share. None keeps rows; each reuses the caller's batch.

use std::sync::Arc;

use super::fields::pass;
use super::prefix::{Stop, first_failure};
use super::project::takes_apart;
use super::{BoxedOp, Context, Known, Lacked, OUT_ROWS, Operator, Part, Told, Wanted};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::{Val, broadcast, eval, qual};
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

/// Whether whatever acts among `exprs` is `nextval`, which no other row nor column can tell when it
/// was called.
pub(super) fn only_take_numbers<'a>(exprs: impl Iterator<Item = &'a Expr>) -> bool {
    let mut only = true;
    for e in exprs {
        e.visit(&mut |e| {
            only &= !matches!(e, Expr::Func { func, .. } if func.acts() && !func.takes_numbers());
        });
    }
    only
}

/// `VALUES (..), (..)`: constant rows, evaluated when first read.
pub struct ValuesOp {
    schema: Arc<Schema>,
    rows: Vec<Vec<Expr>>,
    at: usize,
    /// The rows of a batch: one where an expression acts, as in [`super::Project`].
    piece: usize,
    /// Columns that are the same call of `nextval` in each row, which are computed as columns: the
    /// log is then written once for all their numbers.
    taken: Vec<usize>,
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
            taken: Vec::new(),
        }
    }

    /// Finds the columns whose numbers may be taken together.
    fn take_together(&mut self) {
        let Some((first, others)) = self.rows.split_first() else {
            return;
        };
        let acting: Vec<usize> = (0..first.len()).filter(|&c| first[c].acts()).collect(); // ALLOC: the columns
        let calls: Vec<Expr> = acting.iter().map(|&c| first[c].clone()).collect(); // ALLOC: the columns
        let alike = |row: &Vec<Expr>| {
            let mut columns = row.iter().zip(first);
            columns.all(|(e, f)| if f.acts() { e == f } else { !e.acts() })
        };
        if !others.is_empty() && takes_apart(&calls) && others.iter().all(alike) {
            self.taken = acting;
        }
    }
}

impl Operator for ValuesOp {
    fn all(&mut self) {
        // They are computed in their order all the same.
        if only_take_numbers(self.rows.iter().flatten()) {
            self.piece = OUT_ROWS;
            self.take_together();
        }
    }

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
            for (k, (c, e)) in cols.iter_mut().zip(row).enumerate() {
                if !self.taken.contains(&k) {
                    c.push(&eval_row(e, &[], &cx.env)?)?;
                }
            }
        }
        let n = end - self.at;
        let none = Batch::new(Vec::new(), n);
        for &k in &self.taken {
            cols[k] = match eval(&self.rows[self.at][k], &none, Sel::All(n), &cx.env)? {
                Val::Col(c) => c.into_owned(),
                Val::Const(d, ty) => broadcast(&d, ty, n, Sel::All(n), cx.env.budget)?,
            };
        }
        *out = Batch::new(cols, n);
        self.at = end;
        Ok(true)
    }

    fn again(&mut self) -> bool {
        self.at = 0;
        true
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

pub(super) fn set(out: &mut Batch, k: usize, c: Column) {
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
    dropped: u64,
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
            dropped: 0,
        }
    }
}

impl Operator for Filter {
    fn told(&self) -> Told {
        let below = self.input.told();
        Told {
            dropped: self.dropped + below.dropped,
            shut: self.open == Some(false),
            ..below
        }
    }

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
        let read = out.rows();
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
        self.dropped += (read - out.rows()) as u64;
        Ok(true)
    }

    fn again(&mut self) -> bool {
        (self.open, self.pending) = (None, None);
        self.input.again()
    }

    fn expect(&mut self, rows: usize) {
        // Nobody knows how many rows it takes.
        let passing = if self.predicate.is_some() { 4 } else { 1 };
        self.input.expect(rows.saturating_mul(passing));
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        pass(&mut *self.input, &self.predicate, column, names);
    }

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        // Each row makes such a call, whether it is wanted or not.
        !self.predicate.as_ref().is_some_and(Expr::is_volatile) && self.input.finds(columns)
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        self.pending = None;
        self.input.only(keys)
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        if !self.predicate.as_ref().is_some_and(Expr::is_volatile) {
            self.input.lacks(columns, keys);
        }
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
            dropped: 0,
        }))
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        self.input.split()
    }

    fn feed(&mut self, part: Part) {
        self.input.feed(part);
    }
}
