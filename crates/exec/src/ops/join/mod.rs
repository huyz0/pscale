//! `HashJoin` and `NestedLoopJoin`: the right side is read whole into
//! columns (its rows with a null key dropped, as no equality matches
//! them), hashed on its keys into chains; each left batch is probed row by
//! row. A nested loop is the same join with no keys, every right row a
//! candidate. Candidate pairs are gathered into batches of at most
//! `OUT_ROWS` rows, left columns then right, and the residual condition
//! is tested on them. A left join adds each left row no pair kept, its
//! right columns null (a null row kept after the right's rows); a semi or
//! anti join narrows the left batch's selection.
//!
//! The right side is read only once a left row is (an empty left side
//! leaves it unread), as `ExecHashJoin` does when it fetches the outer side
//! first; it builds first instead when the outer's startup cost is high,
//! which a plan without costs cannot tell, so such a plan's build-side
//! error may go unraised here (a recorded difference, AC-82). An empty
//! right side ends a hash inner or semi join after that first left batch,
//! its keys unevaluated; a nested loop reads every left row, as
//! `ExecNestLoop`. A left row whose key or residual raises waits for the
//! rows before it to be handed out, as in the other operators.

mod build;
mod probe;
mod seek;

use std::sync::Arc;

use self::build::Build;
use super::basic::{filter_or_defer, reset};
use super::prefix::first_failure;
use super::{BoxedOp, Context, Known, OUT_ROWS, Operator, Part, hash};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::{eval, qual};
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::plan::JoinKind;
use crate::types::Schema;

const NONE: u32 = u32::MAX;

/// A join of two inputs (see the module documentation).
pub struct Join {
    left: BoxedOp,
    right: Option<BoxedOp>,
    kind: JoinKind,
    left_keys: Vec<Expr>,
    right_keys: Vec<Expr>,
    residual: Option<Expr>,
    schema: Arc<Schema>,
    hash_mask: u64,
    /// Shared with the copies that others run.
    build: Arc<Build>,
    budget: MemoryBudget,
    /// The left batch being probed and its state.
    probe: Batch,
    probing: bool,
    /// Whether the probe batch gave any batch out.
    gave: bool,
    rows: Vec<u32>,
    /// The left keys: a probe column's number, or a computed column.
    pkeys: Vec<KeyCol>,
    /// Pairs gathered for a semi or anti join's residual.
    scratch: Batch,
    phashes: Vec<u64>,
    seek: seek::Seek,
    /// The next row of `rows` and its next candidate position (`NONE`:
    /// start).
    at: usize,
    chain: u32,
    /// Per position in `rows`: its first candidate, and then (semi, anti) the
    /// next to try.
    tried: Vec<u32>,
    /// Positions in `rows` still open (semi, anti).
    open: Vec<u32>,
    /// Per left row: a pair of it was kept.
    matched: Vec<bool>,
    /// Left rows to null-extend, after the pairs (left joins).
    tail: usize,
    pl: Vec<u32>,
    pr: Vec<u32>,
    sel: Vec<u32>,
    pending: Option<ExecError>,
    /// An error of a left row: raised once the rows before it are out.
    held: Option<ExecError>,
}

impl Join {
    /// A join of `left` and `right` on `keys` (`left = right`, null never
    /// matching) and then `residual` over both sides' columns.
    pub fn new(
        left: BoxedOp,
        right: BoxedOp,
        kind: JoinKind,
        keys: Vec<(Expr, Expr)>,
        residual: Option<Expr>,
        schema: impl Into<Arc<Schema>>,
        budget: &MemoryBudget,
    ) -> Join {
        let (left_keys, right_keys) = keys.into_iter().unzip();
        let build = Arc::default();
        let schema = schema.into();
        let keys = (left_keys, right_keys);
        Join::over(
            left,
            Some(right),
            kind,
            keys,
            residual,
            schema,
            build,
            budget,
        )
    }

    #[allow(clippy::too_many_arguments, reason = "a join's parts, given twice")]
    fn over(
        left: BoxedOp,
        right: Option<BoxedOp>,
        kind: JoinKind,
        (left_keys, right_keys): (Vec<Expr>, Vec<Expr>),
        residual: Option<Expr>,
        schema: Arc<Schema>,
        build: Arc<Build>,
        budget: &MemoryBudget,
    ) -> Join {
        Join {
            left,
            right,
            kind,
            left_keys,
            right_keys,
            residual,
            schema,
            hash_mask: u64::MAX,
            build,
            budget: budget.clone(),
            probe: Batch::empty(),
            probing: false,
            gave: false,
            rows: Vec::new(),
            pkeys: Vec::new(),
            scratch: Batch::empty(),
            phashes: Vec::new(),
            seek: seek::Seek::default(),
            at: 0,
            chain: NONE,
            tried: Vec::new(),
            open: Vec::new(),
            matched: Vec::new(),
            tail: 0,
            pl: Vec::new(),
            pr: Vec::new(),
            sel: Vec::new(),
            pending: None,
            held: None,
        }
    }

    /// Cuts every hash to `mask`'s bits, so that tests make chains collide.
    #[cfg(test)]
    pub(crate) fn with_hash_mask(mut self, mask: u64) -> Join {
        self.hash_mask = mask;
        self
    }

    /// Starts probing the left batch in `probe`.
    fn start(&mut self, cx: &Context<'_>) -> Result<()> {
        self.rows.clear();
        self.probe.live().for_each(|i| self.rows.push(i as u32));
        // A key that raises on a row: the rows before it are probed, and
        // its error is held until they are out, as Postgres raises it on
        // reaching that row.
        let (probe, env) = (&self.probe, &cx.env);
        let computed = |sel: Sel<'_>| -> Result<()> {
            for e in &self.left_keys {
                if !matches!(e, Expr::Column(_)) {
                    eval(e, probe, sel, env)?;
                }
            }
            Ok(())
        };
        if let Err(e) = computed(Sel::Some(&self.rows)) {
            let (rows, e) = first_failure(Sel::Some(&self.rows), e, computed);
            self.rows = rows;
            self.held = Some(e.into_error());
        }
        for e in &self.left_keys {
            self.pkeys.push(match e {
                Expr::Column(i) => KeyCol::Probe(*i),
                _ => KeyCol::Owned(
                    eval(e, &self.probe, Sel::Some(&self.rows), &cx.env)?.into_column(
                        self.probe.len,
                        Sel::Some(&self.rows),
                        &cx.env,
                    )?,
                ),
            });
        }
        self.phashes.clear();
        self.phashes.resize(self.rows.len(), 0);
        for k in &self.pkeys {
            hash::hash_column(k.of(&self.probe), &self.rows, &mut self.phashes);
        }
        for h in &mut self.phashes {
            *h = hash::finish(*h) & self.hash_mask;
        }
        self.matched.clear();
        self.matched.resize(self.probe.len, false);
        self.at = 0;
        self.chain = NONE;
        self.tail = 0;
        self.open.clear();
        self.seek();
        if self.kind.narrows() {
            if self.residual.is_some() {
                self.open.extend(0..self.rows.len() as u32);
            } else {
                // Any match decides.
                for (&l, &p) in self.rows.iter().zip(&self.tried) {
                    self.matched[l as usize] = p != NONE;
                }
            }
        }
        self.probing = true;
        Ok(())
    }

    /// Left key `k`'s column.
    fn pkey(&self, k: usize) -> &Column {
        self.pkeys[k].of(&self.probe)
    }

    /// Makes `out` a batch of no rows, once the right side is read.
    fn nothing(&mut self, out: &mut Batch) -> Result<()> {
        if self.kind.narrows() {
            std::mem::swap(out, &mut self.probe);
            out.sel = Some(Vec::new());
            return Ok(());
        }
        self.pl.clear();
        self.pr.clear();
        self.pairs(out)
    }

    /// The pairs in `pl`/`pr` as `out`'s rows, left columns then right,
    /// refilling `out`'s columns in place.
    fn pairs(&mut self, out: &mut Batch) -> Result<()> {
        let srcs = self.probe.columns.iter().chain(&self.build.cols);
        let fits = out.columns.len() == self.probe.columns.len() + self.build.cols.len()
            && out
                .columns
                .iter()
                .zip(srcs.clone())
                .all(|(o, c)| o.ty == c.ty);
        if !fits {
            out.columns = srcs
                .clone()
                .map(|c| Column::with_capacity(c.ty, OUT_ROWS))
                .collect::<Result<_>>()?;
        }
        let w = self.probe.columns.len();
        for (n, (o, c)) in out.columns.iter_mut().zip(srcs).enumerate() {
            reset(o);
            let at = if n < w { &self.pl } else { &self.pr };
            o.extend_from(c, Sel::Some(at))?;
        }
        out.len = self.pl.len();
        // A selection's buffer is kept for the residual's next one.
        if let Some(s) = out.sel.take()
            && self.sel.capacity() == 0
        {
            self.sel = s;
        }
        Ok(())
    }

    /// Tests the residual on `out`'s rows, marks the kept pairs' left rows
    /// and leaves the kept rows as `out`'s selection.
    fn keep(&mut self, out: &mut Batch, cx: &Context<'_>) -> Result<()> {
        if let Some(f) = &self.residual {
            filter_or_defer(
                f,
                out,
                out.live(),
                &cx.env,
                &mut self.sel,
                &mut self.pending,
            )?;
            for &i in &self.sel {
                self.matched[self.pl[i as usize] as usize] = true;
            }
            let s = std::mem::take(&mut self.sel);
            self.sel = out.sel.replace(s).unwrap_or_default();
        } else {
            for &l in &self.pl {
                self.matched[l as usize] = true;
            }
        }
        Ok(())
    }
}

impl Join {
    /// Marks the left rows of the pairs in `b` that the residual keeps
    /// (semi, anti). If the residual raises, the pairs are retried one at
    /// a time in order, each row's skipped once it has a kept pair, so the
    /// error is raised only where Postgres, stopping a row at its first
    /// kept pair, would reach it.
    /// Returns the failing left row's position in `rows` and its error.
    fn decide(&mut self, b: &Batch, cx: &Context<'_>) -> Option<(usize, ExecError)> {
        // Without one, no pair was made: a row's first match decided it.
        let f = self.residual.as_ref()?;
        if qual(f, b, b.live(), &cx.env, &mut self.sel).is_ok() {
            for &j in &self.sel {
                self.matched[self.pl[j as usize] as usize] = true;
            }
            return None;
        }
        for j in 0..self.pl.len() {
            let l = self.pl[j] as usize;
            if self.matched[l] {
                continue;
            }
            if let Err(e) = qual(f, b, Sel::Some(&[j as u32]), &cx.env, &mut self.sel) {
                // `rows` is in order and holds `l`.
                return Some((self.rows.partition_point(|&r| (r as usize) < l), e));
            }
            if !self.sel.is_empty() {
                self.matched[l] = true;
            }
        }
        None
    }
}

/// A left key's values.
enum KeyCol {
    /// The probe batch's column.
    Probe(usize),
    /// Computed over the probe batch.
    Owned(Column),
}

impl KeyCol {
    fn of<'a>(&'a self, probe: &'a Batch) -> &'a Column {
        match self {
            KeyCol::Probe(i) => &probe.columns[*i],
            KeyCol::Owned(c) => c,
        }
    }
}

/// The key expressions' values over `sel` of `batch`, as full columns.
fn key_columns(
    keys: &[Expr],
    batch: &Batch,
    sel: Sel<'_>,
    cx: &Context<'_>,
) -> Result<Vec<Column>> {
    keys.iter()
        .map(|e| eval(e, batch, sel, &cx.env)?.into_column(batch.len, sel, &cx.env))
        .collect()
}

impl Operator for Join {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn rest(&mut self) {
        self.left.rest();
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        loop {
            if let Some(e) = self.pending.take() {
                return Err(e);
            }
            cx.check()?;
            if !self.probing {
                // The last batch's keys are read no more; they may be large.
                self.pkeys.clear();
                if !self.left.next(cx, &mut self.probe)? {
                    return Ok(false);
                }
                if self.probe.rows() == 0 {
                    if self.right.is_some() {
                        continue;
                    }
                    self.nothing(out)?;
                    return Ok(true);
                }
                if let Some(right) = self.right.take() {
                    self.build(right, cx)?;
                }
                // ExecHashJoin's shortcut; ExecNestLoop reads every outer row.
                if self.build.rows == 0
                    && !self.right_keys.is_empty()
                    && matches!(self.kind, JoinKind::Inner | JoinKind::Semi)
                {
                    return Ok(false);
                }
                if self.build.rows == 0 && self.kind == JoinKind::NotIn && !self.build.null {
                    // Nothing to compare with: the keys are not computed.
                    std::mem::swap(out, &mut self.probe);
                    return Ok(true);
                }
                self.start(cx)?;
            }
            match self.kind {
                JoinKind::Inner | JoinKind::Left => {
                    if self.candidates() {
                        self.gave = true;
                        self.pairs(out)?;
                        self.keep(out, cx)?;
                        return Ok(true);
                    }
                    if self.kind == JoinKind::Left && self.null_extend() {
                        self.gave = true;
                        self.pairs(out)?;
                        return Ok(true);
                    }
                    self.probing = false;
                    if let Some(e) = self.held.take() {
                        return Err(e);
                    }
                    if std::mem::take(&mut self.gave) {
                        continue;
                    }
                    // Nothing of this batch: whoever helps may leave.
                    self.nothing(out)?;
                    return Ok(true);
                }
                JoinKind::Semi | JoinKind::Anti | JoinKind::NotIn => {
                    while self.tries() {
                        cx.check()?;
                        let mut b = std::mem::replace(&mut self.scratch, Batch::empty());
                        self.pairs(&mut b)?;
                        let r = self.decide(&b, cx);
                        self.scratch = b;
                        if let Some((at, e)) = r {
                            // The rows before the failing one are decided
                            // first; the error waits for them.
                            self.rows.truncate(at);
                            self.open.retain(|&i| (i as usize) < at);
                            self.held = Some(e);
                        }
                    }
                    let want = self.kind == JoinKind::Semi;
                    self.sel.clear();
                    let rows = self.rows.iter().copied();
                    self.sel
                        .extend(rows.filter(|&l| self.matched[l as usize] == want));
                    if self.kind == JoinKind::NotIn {
                        self.certain();
                    }
                    self.probing = false;
                    self.pending = self.held.take();
                    std::mem::swap(out, &mut self.probe);
                    let s = std::mem::take(&mut self.sel);
                    self.sel = out.sel.replace(s).unwrap_or_default();
                    return Ok(true);
                }
            }
        }
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        let exprs = self.left_keys.iter().chain(&self.residual);
        if self.right.is_some() || !exprs.into_iter().all(|e| known.allows(e)) {
            return None;
        }
        let join = Join::over(
            self.left.fork(known)?,
            None,
            self.kind,
            (self.left_keys.clone(), self.right_keys.clone()),
            self.residual.clone(),
            Arc::clone(&self.schema),
            Arc::clone(&self.build),
            &self.budget,
        );
        Some(Box::new(Join {
            hash_mask: self.hash_mask,
            ..join
        }))
    }

    fn split(&mut self) -> Result<Vec<Part>> {
        self.left.split()
    }

    fn feed(&mut self, part: Part) {
        self.left.feed(part);
    }
}
