//! `LIMIT` and `OFFSET`: counts evaluated once before the first row, then
//! the input's rows narrowed to the window. Past the window the input is
//! never asked for more, so a row there never raises.

use super::{BoxedOp, Context, Operator};
use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::scalar::eval::eval_row;
use crate::types::{Datum, Field};

/// `LIMIT` and `OFFSET`, each evaluated once before the first row.
pub struct Limit<'q> {
    input: BoxedOp<'q>,
    limit: Option<Expr>,
    offset: Option<Expr>,
    /// Rows still to skip and to pass; `None` until evaluated.
    counts: Option<(u64, u64)>,
    sel: Vec<u32>,
}

impl<'q> Limit<'q> {
    /// The first `limit` rows of `input` after skipping `offset`.
    pub fn new(input: BoxedOp<'q>, limit: Option<Expr>, offset: Option<Expr>) -> Limit<'q> {
        Limit {
            input,
            limit,
            offset,
            counts: None,
            sel: Vec::new(),
        }
    }
}

/// Evaluates a LIMIT or OFFSET: null is no bound, a negative one an error.
fn count(e: Option<&Expr>, cx: &Context<'_>, state: SqlState, what: &str) -> Result<Option<u64>> {
    let Some(e) = e else { return Ok(None) };
    match eval_row(e, &[], &cx.env)? {
        Datum::Null => Ok(None),
        Datum::Int8(n) if n >= 0 => Ok(Some(n as u64)),
        Datum::Int4(n) if n >= 0 => Ok(Some(n as u64)),
        Datum::Int8(_) | Datum::Int4(_) => Err(ExecError::new(
            state,
            format!("{what} must not be negative"),
        )),
        d => Err(ExecError::new(
            SqlState::DatatypeMismatch,
            format!("{what} of {d:?}"),
        )),
    }
}

impl<'q> Operator<'q> for Limit<'q> {
    fn schema(&self) -> &[Field] {
        self.input.schema()
    }

    fn next(&mut self, cx: &Context<'q>, out: &mut Batch) -> Result<bool> {
        if self.counts.is_none() {
            let l = count(
                self.limit.as_ref(),
                cx,
                SqlState::InvalidRowCountInLimitClause,
                "LIMIT",
            )?;
            let o = count(
                self.offset.as_ref(),
                cx,
                SqlState::InvalidRowCountInResultOffsetClause,
                "OFFSET",
            )?;
            self.counts = Some((o.unwrap_or(0), l.unwrap_or(u64::MAX)));
        }
        let Some((skip, left)) = self.counts.as_mut() else {
            unreachable!("set above")
        };
        if *left == 0 || !self.input.next(cx, out)? {
            return Ok(false);
        }
        let live = out.rows() as u64;
        if *skip == 0 && live <= *left {
            *left -= live;
            return Ok(true);
        }
        self.sel.clear();
        let from = (*skip).min(live);
        let mut k = 0u64;
        out.live().for_each(|i| {
            if k >= from && k - from < *left {
                self.sel.push(i as u32);
            }
            k += 1;
        });
        *skip -= from;
        *left -= self.sel.len() as u64;
        let s = std::mem::take(&mut self.sel);
        self.sel = out.sel.replace(s).unwrap_or_default();
        Ok(true)
    }
}
