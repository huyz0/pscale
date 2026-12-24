//! Functions that give rows, in `FROM` or in a select list: each input row
//! beside every row of its sets.

use std::ops::Range;
use std::sync::Arc;

use super::basic::reset;
use super::{BoxedOp, Context, OUT_ROWS, Operator};
use crate::batch::{Batch, Bitmap, Column, Sel, Values, push_default};
use crate::error::{ExecError, Result};
use crate::eval::qual;
use crate::expr::Expr;
use crate::sets::{Args, Gen, Paths, SetFunc, valid};
use crate::types::Schema;

/// The bytes of kept strings a batch may repeat before it ends early.
const CARRIED_BYTES: usize = 4 << 20;

struct Set {
    func: SetFunc,
    /// Its arguments among the input's columns.
    args: Range<usize>,
    /// Its columns among the output's.
    cols: Range<usize>,
    /// Its rows for the current input row.
    rows: Gen,
    /// What it leaves from row to row, if it reads paths.
    paths: Paths,
}

/// Every input row beside each row of its sets.
pub struct Expand {
    /// The kept columns, then every set's arguments in order.
    input: BoxedOp,
    carried: usize,
    sets: Vec<Set>,
    schema: Arc<Schema>,
    ordinality: bool,
    outer: bool,
    on: Option<Expr>,
    batch: Batch,
    /// The batch's live rows.
    rows: Vec<u32>,
    /// The current one, whose sets have begun once `given` is there: how many
    /// rows they have given.
    at: usize,
    given: Option<u64>,
    /// Whether the condition held for one of the rows of the input row whose
    /// rows were joined last, if its row of nulls has not come yet.
    matched: bool,
    /// The last rows of the output that are not to be given: those past the
    /// one a set failed on.
    dropped: usize,
    /// How many rows each set just gave.
    counts: Vec<usize>,
    /// Which input row each output row repeats.
    repeats: Vec<u32>,
    /// Output rows of nulls, each kept if no row of its input row's is.
    spare: Vec<u32>,
    kept: Vec<u32>,
    /// An error held back until more rows are asked for.
    failed: Option<ExecError>,
}

impl Expand {
    /// `input` gives the `carried` columns that are kept, then the arguments
    /// of each of `sets`, as many as each is given with, which gives as many
    /// columns as it is given with.
    pub fn new(
        input: BoxedOp,
        carried: usize,
        sets: impl IntoIterator<Item = (SetFunc, usize, usize)>,
        (ordinality, outer, on): (bool, bool, Option<Expr>),
        schema: Arc<Schema>,
    ) -> Expand {
        let (mut arg, mut col) = (carried, carried);
        let sets = sets.into_iter().map(|(func, args, cols)| {
            let set = Set {
                func,
                args: arg..arg + args,
                cols: col..col + cols,
                rows: Gen::Done,
                paths: Paths::default(),
            };
            (arg, col) = (arg + args, col + cols);
            set
        });
        Expand {
            sets: sets.collect(),
            input,
            carried,
            schema,
            ordinality,
            outer,
            on,
            batch: Batch::empty(),
            rows: Vec::new(),
            at: 0,
            given: None,
            matched: false,
            dropped: 0,
            counts: Vec::new(),
            repeats: Vec::new(),
            spare: Vec::new(),
            kept: Vec::new(),
            failed: None,
        }
    }

    /// Reads input until there is a row; false at its end.
    fn advance(&mut self, cx: &Context<'_>) -> Result<bool> {
        while self.at == self.rows.len() {
            (self.at, self.given) = (0, None);
            self.rows.clear();
            if !self.input.next(cx, &mut self.batch)? {
                return Ok(false);
            }
            let rows = &mut self.rows;
            self.batch.live().for_each(|i| rows.push(i as u32));
        }
        Ok(true)
    }

    /// The bytes of the current row's kept strings.
    fn string_bytes(&self) -> usize {
        let row = self.rows[self.at] as usize;
        let kept = self.batch.columns[..self.carried].iter();
        kept.map(|c| match c.values {
            Values::Bytes { .. } => c.values.bytes(row).len(),
            _ => 0,
        })
        .sum()
    }

    /// Appends rows of the current input row's sets, up to `room`, and
    /// returns how many; fewer at their end.
    fn fill(&mut self, cx: &Context<'_>, out: &mut Batch, room: usize) -> Result<usize> {
        let row = self.rows[self.at] as usize;
        let columns = &self.batch.columns;
        if self.given.is_none() {
            for s in &mut self.sets {
                let columns = &columns[s.args.clone()];
                let args = Args { columns, row };
                s.rows = s.func.start(args, &mut s.paths, &cx.env)?;
            }
            self.given = Some(0);
        }
        self.counts.clear();
        let mut least = usize::MAX;
        for s in &mut self.sets {
            let columns = &columns[s.args.clone()];
            let cols = &mut out.columns[s.cols.clone()];
            let args = Args { columns, row };
            let mut failed = None;
            let n = (s.rows).fill(args, &mut s.paths, cols, room, &cx.env, &mut failed)?;
            if let Gen::Done = s.rows {
                s.paths.release();
            }
            self.counts.push(n);
            // Of several that fail the first row to is reached first.
            if failed.is_some() && n < least {
                (least, self.failed) = (n, failed);
            }
        }
        let most = self.counts.iter().copied().max().unwrap_or(0);
        self.dropped = most.saturating_sub(least);
        for (s, n) in self.sets.iter().zip(&self.counts) {
            for c in &mut out.columns[s.cols.clone()] {
                pad(c, most - n)?;
            }
        }
        if self.ordinality
            && let Some(c) = out.columns.last_mut()
            && let Values::I64(v) = &mut c.values
        {
            let given = self.given.unwrap_or(0) as i64;
            v.extend(given + 1..=given + most as i64);
            valid(c);
        }
        Ok(most)
    }

    /// Of an outer join's rows, those its condition holds for, and a row of
    /// nulls where it holds for none.
    fn join(&mut self, on: &Expr, cx: &Context<'_>, out: &mut Batch) -> Result<()> {
        let mut spare = self.spare.iter().copied().peekable();
        let real: Vec<u32> = (0..(out.len - self.dropped) as u32)
            .filter(|i| spare.next_if_eq(i).is_none())
            .collect();
        qual(on, out, Sel::Some(&real), &cx.env, &mut self.kept)?;
        let mut live = Vec::with_capacity(self.kept.len() + self.spare.len());
        let mut kept = self.kept.iter().copied().peekable();
        for &null in &self.spare {
            while let Some(i) = kept.next_if(|i| *i < null) {
                live.push(i);
                self.matched = true;
            }
            if !std::mem::take(&mut self.matched) {
                live.push(null);
            }
        }
        for i in kept {
            live.push(i);
            self.matched = true;
        }
        out.sel = Some(live);
        Ok(())
    }
}

/// Appends `n` nulls.
fn pad(c: &mut Column, n: usize) -> Result<()> {
    if n == 0 {
        return Ok(());
    }
    let len = c.len();
    let bits = c.validity.get_or_insert_with(|| Bitmap::all_set(len));
    for _ in 0..n {
        bits.push(false);
        push_default(&mut c.values)?;
    }
    Ok(())
}

impl Operator for Expand {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn rest(&mut self) {
        self.input.rest();
    }

    fn again(&mut self) -> bool {
        self.rows.clear();
        (self.at, self.given, self.matched) = (0, None, false);
        self.failed = None;
        self.input.again()
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        cx.check()?;
        if let Some(e) = self.failed.take() {
            return Err(e);
        }
        if !self.advance(cx)? {
            return Ok(false);
        }
        out.columns.truncate(self.schema.len());
        for (k, f) in self.schema.iter().enumerate() {
            match out.columns.get_mut(k) {
                Some(c) if c.ty.kind == f.ty.kind && c.charge.is_none() => {
                    reset(c);
                    c.ty = f.ty;
                }
                Some(c) => *c = Column::with_capacity(f.ty, OUT_ROWS)?,
                None => out.columns.push(Column::with_capacity(f.ty, OUT_ROWS)?),
            }
        }
        self.repeats.clear();
        self.spare.clear();
        self.dropped = 0;
        let (mut n, mut held) = (0, 0);
        while n < OUT_ROWS && held < CARRIED_BYTES && self.at < self.rows.len() {
            let bytes = self.string_bytes();
            let most = (CARRIED_BYTES - held).checked_div(bytes);
            let room = most.map_or(OUT_ROWS, |m| m.max(1)).min(OUT_ROWS - n);
            let mut got = match self.fill(cx, out, room) {
                Ok(got) => got,
                Err(e) if n > 0 && self.given.is_none() => {
                    self.failed = Some(e);
                    break;
                }
                Err(e) => return Err(e),
            };
            let given = self.given.unwrap_or(0) + got as u64;
            self.given = Some(given);
            if got < room && self.failed.is_none() {
                // Where a condition may drop every row, one of nulls stands by.
                if self.outer && (given == 0 || self.on.is_some()) {
                    (out.columns[self.carried..].iter_mut()).try_for_each(|c| pad(c, 1))?;
                    self.spare.push((n + got) as u32);
                    got += 1;
                }
                self.repeats.resize(n + got, self.rows[self.at]);
                self.at += 1;
                self.given = None;
            } else {
                self.repeats.resize(n + got, self.rows[self.at]);
            }
            n += got;
            held += got * bytes;
            if self.failed.is_some() {
                break;
            }
        }
        for (c, from) in out
            .columns
            .iter_mut()
            .zip(&self.batch.columns[..self.carried])
        {
            c.extend_from(from, Sel::Some(&self.repeats))?;
        }
        out.len = n;
        let given = n - self.dropped;
        out.sel = (given < n).then(|| (0..given as u32).collect());
        if let Some(on) = self.on.take() {
            let joined = self.join(&on, cx, out);
            self.on = Some(on);
            joined?;
        }
        Ok(true)
    }
}
