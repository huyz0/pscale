//! Streaming operators: `VALUES`, the table scan, filter, projection and
//! `LIMIT`/`OFFSET`. None keeps rows; each reuses the caller's batch.

use super::prefix::first_failure;
use super::{BoxedOp, Context, OUT_ROWS, Operator, RowCursor};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::{Val, eval, qual};
use crate::expr::Expr;
use crate::plan::TableRef;
use crate::row::Decoder;
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Field, Schema};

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
    schema: Schema,
    rows: Vec<Vec<Expr>>,
    at: usize,
}

impl ValuesOp {
    /// Rows of expressions over no input.
    pub fn new(schema: Schema, rows: Vec<Vec<Expr>>) -> ValuesOp {
        ValuesOp {
            schema,
            rows,
            at: 0,
        }
    }
}

impl<'q> Operator<'q> for ValuesOp {
    fn schema(&self) -> &[Field] {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'q>, out: &mut Batch) -> Result<bool> {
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

/// A full scan of a table's rows with an optional filter, decoding only
/// the columns the filter and the projection read.
pub struct SeqScan<'q> {
    table: TableRef,
    projection: Vec<usize>,
    filter: Option<Expr>,
    schema: Schema,
    wanted: Vec<bool>,
    cursor: Option<Box<dyn RowCursor + 'q>>,
    /// Reads the table's row values, planned when the scan opens.
    decoder: Option<Decoder>,
    done: bool,
    /// The table's columns, refilled per batch (unread ones stay empty).
    cols: Vec<Column>,
    sel: Vec<u32>,
    /// An error held back until more rows are asked for.
    pending: Option<ExecError>,
}

impl<'q> SeqScan<'q> {
    /// A scan of `table` yielding `projection`'s columns where `filter`
    /// (over the table's columns) is true.
    pub fn new(
        table: TableRef,
        projection: Vec<usize>,
        filter: Option<Expr>,
        schema: Schema,
    ) -> SeqScan<'q> {
        let mut wanted = vec![false; table.columns.len()];
        projection.iter().for_each(|&i| wanted[i] = true);
        if let Some(f) = &filter {
            f.visit(&mut |x| {
                if let Expr::Column(i) = x {
                    wanted[*i] = true;
                }
            });
        }
        SeqScan {
            table,
            projection,
            filter,
            schema,
            wanted,
            cursor: None,
            decoder: None,
            done: false,
            cols: Vec::new(),
            sel: Vec::new(),
            pending: None,
        }
    }
}

impl<'q> Operator<'q> for SeqScan<'q> {
    fn schema(&self) -> &[Field] {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'q>, out: &mut Batch) -> Result<bool> {
        if let Some(e) = self.pending.take() {
            return Err(e);
        }
        if self.done {
            return Ok(false);
        }
        if self.cursor.is_none() {
            self.cursor = Some(cx.source.scan(&self.table)?);
            self.cols = self
                .table
                .columns
                .iter()
                .map(|f| Column::with_capacity(f.ty, OUT_ROWS))
                .collect::<Result<_>>()?;
            self.decoder = Some(Decoder::new(&self.table.columns, &self.wanted)?);
        }
        let (Some(cursor), Some(decoder)) = (self.cursor.as_mut(), self.decoder.as_mut()) else {
            unreachable!("opened above")
        };
        decoder.restart();
        self.cols
            .iter_mut()
            .zip(&self.wanted)
            .filter(|(_, w)| **w)
            .for_each(|(c, _)| reset(c));
        let mut n = 0;
        while n < OUT_ROWS {
            match cursor.next_row()? {
                Some(bytes) => decoder.row(bytes, &mut self.cols)?,
                None => {
                    self.done = true;
                    break;
                }
            }
            n += 1;
        }
        decoder.finish(&mut self.cols);
        if n == 0 {
            return Ok(false);
        }
        let mut sel = None;
        if let Some(f) = &self.filter {
            // The filter reads the table's columns by ordinal; unread ones
            // are empty and never touched.
            let view = Batch {
                columns: std::mem::take(&mut self.cols),
                len: n,
                sel: None,
            };
            let r = filter_or_defer(
                f,
                &view,
                Sel::All(n),
                &cx.env,
                &mut self.sel,
                &mut self.pending,
            );
            self.cols = view.columns;
            r?;
            sel = Some(std::mem::take(&mut self.sel));
        }
        place(out, &mut self.cols, &self.projection, n)?;
        if let Some(s) = sel {
            // Hand the selection over and take the old one back to reuse.
            self.sel = out.sel.replace(s).unwrap_or_default();
        } else {
            out.sel = None;
        }
        Ok(true)
    }
}

/// Moves the columns at `picks` from `from` into `out` (swapping buffers,
/// so `from` gets `out`'s old ones back to refill), cloning a column
/// picked twice.
fn place(out: &mut Batch, from: &mut [Column], picks: &[usize], n: usize) -> Result<()> {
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
pub struct Filter<'q> {
    input: BoxedOp<'q>,
    /// The conjuncts that read columns, tested on each row.
    predicate: Option<Expr>,
    /// The conjuncts over no column, evaluated once before the input.
    gate: Vec<Expr>,
    /// Whether the gate held, once evaluated.
    open: Option<bool>,
    sel: Vec<u32>,
    pending: Option<ExecError>,
}

impl<'q> Filter<'q> {
    /// Rows of `input` where `predicate` is true. Its conjuncts over no
    /// column are evaluated once, before the input is read, as Postgres's
    /// gating `Result` evaluates pseudoconstant quals: their error is
    /// raised even over an empty input, and a false one reads nothing.
    pub fn new(input: BoxedOp<'q>, predicate: Expr) -> Filter<'q> {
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

impl<'q> Operator<'q> for Filter<'q> {
    fn schema(&self) -> &[Field] {
        self.input.schema()
    }

    fn next(&mut self, cx: &Context<'q>, out: &mut Batch) -> Result<bool> {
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
pub struct Project<'q> {
    input: BoxedOp<'q>,
    exprs: Vec<Expr>,
    schema: Schema,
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

impl<'q> Project<'q> {
    /// `exprs` over `input`'s columns.
    pub fn new(input: BoxedOp<'q>, exprs: Vec<Expr>, schema: Schema) -> Project<'q> {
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
            schema,
            batch: Batch::empty(),
            picks,
            shared,
            pending: None,
        }
    }
}

impl<'q> Operator<'q> for Project<'q> {
    fn schema(&self) -> &[Field] {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'q>, out: &mut Batch) -> Result<bool> {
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
