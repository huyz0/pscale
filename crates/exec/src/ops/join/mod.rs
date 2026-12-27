//! `HashJoin` and `NestedLoopJoin`: the right side is read whole into
//! columns (its rows with a null key dropped, as no equality matches
//! them), hashed on its keys into chains; each left batch is probed row by
//! row. A nested loop is the same join with no keys, every right row a
//! candidate. Candidate pairs are gathered into batches of at most
//! `OUT_ROWS` rows, left columns then right, and the residual condition
//! is tested on them. A left join adds each left row no pair kept, its
//! right columns null (a null row kept after the right's rows); a full join
//! does and then gives the right rows no pair kept (`full.rs`); a semi or
//! anti join narrows the left batch's selection.
//!
//! The right side is read only once a left row is (an empty left side
//! leaves it unread), as `ExecHashJoin` does when it fetches the outer side
//! first; it builds first instead when the outer's startup cost is high,
//! which a plan without costs cannot tell, so such a plan's build-side
//! error may go unraised here (a recorded difference, AC-82). An empty
//! right side ends a hash inner or semi join after that first left batch,
//! its keys unevaluated; a nested loop reads every left row, as
//! `ExecNestLoop`. Where only the left side finds rows by the join's keys the
//! right is read first (`few.rs`), and an error in it is raised even if the
//! left is empty, as where Postgres's plan builds first. A left row whose key or residual raises waits for the
//! rows before it to be handed out, as in the other operators.

mod build;
mod decide;
mod few;
mod full;
mod keys;
mod pairs;
mod probe;
mod seek;
mod slots;

use std::sync::Arc;

use self::build::Build;
use self::few::Ahead;
use self::keys::KeyCol;
use super::crew::Shared;
use super::prefix::first_failure;
use super::{BoxedOp, Context, Known, Lacked, Operator, Part, Told, Wanted, hash};
use crate::batch::{Batch, Column, Sel};
use crate::error::{ExecError, Result};
use crate::eval::eval;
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
    /// In a step of a recursion, whether the right side is the same in each.
    repeats: Option<bool>,
    /// The right side after it was read, if the next step has to read it.
    kept: Option<BoxedOp>,
    /// Who helps with a large right side.
    shared: Option<Arc<Shared>>,
    /// Shared with the copies that others run.
    build: Arc<Build>,
    budget: MemoryBudget,
    /// The left batch being probed and its state.
    probe: Batch,
    probing: bool,
    /// What was read of the left side after it.
    ahead: Option<Ahead>,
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
    /// Left rows to null-extend, after the pairs (left and full joins).
    tail: usize,
    /// The right rows that a full join found a pair for.
    met: full::Met,
    pl: Vec<u32>,
    pr: Vec<u32>,
    sel: Vec<u32>,
    pending: Option<ExecError>,
    /// An error of a left row: raised once the rows before it are out.
    held: Option<ExecError>,
    /// Pairs that the residual did not keep.
    dropped: u64,
    /// Whether it asked its left side for keys, or its right one.
    asks: [bool; 2],
    /// What its left side lacks an index for.
    lacked: Option<Arc<Lacked>>,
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
            repeats: None,
            kept: None,
            shared: None,
            build,
            budget: budget.clone(),
            probe: Batch::empty(),
            probing: false,
            ahead: None,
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
            met: full::Met::default(),
            pl: Vec::new(),
            pr: Vec::new(),
            sel: Vec::new(),
            pending: None,
            held: None,
            dropped: 0,
            asks: [false; 2],
            lacked: None,
        }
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

    /// Whether no row of the right side means that there is none.
    fn is_over(&self) -> bool {
        let needs = matches!(self.kind, JoinKind::Inner | JoinKind::Semi);
        self.build.rows == 0 && !self.right_keys.is_empty() && needs
    }

    /// These output columns, without those of the right side.
    fn of_left(&self, columns: &[Option<usize>]) -> Vec<Option<usize>> {
        let left = self.left.schema().len();
        columns.iter().map(|c| c.filter(|c| *c < left)).collect()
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
}

impl Operator for Join {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn told(&self) -> Told {
        Told {
            dropped: self.dropped,
            by_key: self.left.told().by_key,
            asks: self.asks,
            ..Told::default()
        }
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
                if self.right.is_some() && self.right_first(cx)? && self.is_over() {
                    return Ok(false);
                }
                let more = match self.ahead.take() {
                    Some(Ahead::Batch(b)) => {
                        self.probe = b;
                        true
                    }
                    Some(Ahead::Error(e)) => return Err(e),
                    Some(Ahead::End) => false,
                    None => self.left.next(cx, &mut self.probe)?,
                };
                self.answer();
                if !more {
                    return self.unmet(cx, out);
                }
                if self.probe.rows() == 0 {
                    if self.right.is_some() {
                        continue;
                    }
                    self.nothing(out)?;
                    return Ok(true);
                }
                let mut over = false;
                if let Some(mut right) = self.right.take() {
                    let all = self.ask_right(&mut right, cx)?;
                    self.build(right, all, cx)?;
                    over = self.ask_left(cx)?;
                }
                // ExecHashJoin's shortcut; ExecNestLoop reads every outer row.
                if self.is_over() {
                    return Ok(false);
                }
                if over {
                    continue;
                }
                if self.build.rows == 0 && self.kind == JoinKind::NotIn && !self.build.null {
                    // Nothing to compare with: the keys are not computed.
                    std::mem::swap(out, &mut self.probe);
                    return Ok(true);
                }
                self.start(cx)?;
            }
            match self.kind {
                JoinKind::Inner | JoinKind::Left | JoinKind::Full => {
                    if self.candidates() {
                        self.gave = true;
                        self.pairs(out)?;
                        self.keep(out, cx)?;
                        return Ok(true);
                    }
                    if self.kind != JoinKind::Inner && self.null_extend() {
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

    fn finds(&self, columns: &[Option<usize>]) -> bool {
        // A right row of a full join has no pair only if no left row at all is one.
        self.kind != JoinKind::Full && self.left.finds(&self.of_left(columns))
    }

    fn again(&mut self) -> bool {
        self.probing = false;
        self.gave = false;
        self.met.forget();
        // With the same right side as before it asks for nothing.
        self.lacked = None;
        self.pkeys.clear();
        (self.pending, self.held, self.ahead) = (None, None, None);
        if let Some(mut right) = self.kept.take() {
            if !right.again() {
                return false;
            }
            self.right = Some(right);
        }
        self.left.again()
    }

    fn only(&mut self, keys: &Wanted) -> Result<()> {
        self.probing = false;
        // These are asked for instead of its own.
        self.asks[0] = false;
        self.pkeys.clear();
        (self.pending, self.held, self.ahead) = (None, None, None);
        self.left.only(&Wanted {
            columns: self.of_left(&keys.columns),
            keys: Arc::clone(&keys.keys),
        })
    }

    fn lacks(&mut self, columns: &[Option<usize>], keys: &Arc<Lacked>) {
        if self.kind != JoinKind::Full {
            self.left.lacks(&self.of_left(columns), keys);
        }
    }

    fn fork(&self, known: &Known) -> Option<BoxedOp> {
        let exprs = self.left_keys.iter().chain(&self.residual);
        // Each would know of its own pairs alone.
        let full = self.kind == JoinKind::Full;
        if full || self.right.is_some() || !exprs.into_iter().all(|e| known.allows(e)) {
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
            lacked: self.lacked.clone(),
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
