//! Window functions and frames as the executor's.

use pscale_exec::expr::{AggExpr, AggFunc, Bound, Frame, WindowFunc};

use super::lower::Lowerer;
use crate::error::{SqlError, SqlResult};
use crate::ir::{FrameBound, WindowCall, WindowFrame};

impl Lowerer<'_> {
    /// `c` over the columns of the window's input.
    pub(super) fn window(&self, c: &WindowCall) -> SqlResult<WindowFunc> {
        let args = c.args.iter().map(|e| self.expr(e));
        let mut args = args.collect::<SqlResult<Vec<_>>>()?.into_iter();
        if c.aggregate {
            let (arg, second) = (args.next(), args.next());
            let func = match &arg {
                None => AggFunc::CountStar,
                Some(_) => AggFunc::named(c.name).ok_or_else(|| {
                    SqlError::unsupported(&format!("aggregate {} in the executor", c.name))
                })?,
            };
            return Ok(WindowFunc::Agg(AggExpr {
                func,
                arg,
                second,
                distinct: false,
                order: Vec::new(),
                filter: c.filter.as_ref().map(|f| self.expr(f)).transpose()?,
                direct: Vec::new(),
            }));
        }
        let missing = || SqlError::internal("a window function without its argument");
        let mut next = || args.next().ok_or_else(missing);
        Ok(match c.name {
            "row_number" => WindowFunc::RowNumber,
            "rank" => WindowFunc::Rank,
            "dense_rank" => WindowFunc::DenseRank,
            "percent_rank" => WindowFunc::PercentRank,
            "cume_dist" => WindowFunc::CumeDist,
            "ntile" => WindowFunc::Ntile(next()?),
            "first_value" => WindowFunc::First(next()?),
            "last_value" => WindowFunc::Last(next()?),
            "nth_value" => WindowFunc::Nth(next()?, next()?),
            "lag" | "lead" => WindowFunc::Shift {
                ahead: c.name == "lead",
                value: next()?,
                by: args.next(),
                or: args.next(),
            },
            other => {
                let what = format!("window function {other} in the executor");
                return Err(SqlError::unsupported(&what));
            }
        })
    }
}

/// `f`, whose distances read no column.
pub(super) fn frame(f: &WindowFrame) -> SqlResult<Frame> {
    let low = Lowerer { layout: &[] };
    let bound = |b: &FrameBound| {
        Ok(match b {
            FrameBound::First => Bound::First,
            FrameBound::Preceding(e) => Bound::Preceding(low.expr(e)?),
            FrameBound::Current => Bound::Current,
            FrameBound::Following(e) => Bound::Following(low.expr(e)?),
            FrameBound::Last => Bound::Last,
        })
    };
    Ok(Frame {
        mode: f.mode,
        start: bound(&f.start)?,
        end: bound(&f.end)?,
        exclude: f.exclude,
    })
}
