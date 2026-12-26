//! Aggregates as the executor's.

use pscale_exec::expr::{AggExpr, AggFunc, Ordered};

use super::lower::Lowerer;
use crate::error::{SqlError, SqlResult};
use crate::ir::{AggCall, ArrayForm, Expr};
use crate::types;

impl Lowerer<'_> {
    /// `a` over the columns of the grouping's input, and the direct arguments over its `keys`.
    pub(super) fn aggregate(&self, a: &AggCall, keys: &Lowerer<'_>) -> SqlResult<AggExpr> {
        let arg = match &a.arg {
            // A whole row is counted without it: by what tells whether there is one.
            Some(Expr::Array {
                form: ArrayForm::Row { guarded, .. },
                args,
                ..
            }) if a.name == "count"
                && !a.distinct
                && args.iter().all(|e| matches!(e, Expr::Col { .. })) =>
            {
                args.first().filter(|_| *guarded)
            }
            arg => arg.as_ref(),
        };
        let func = match arg {
            None => AggFunc::CountStar,
            Some(_) => agg_func(a)?,
        };
        let arg = arg.map(|e| self.expr(e)).transpose()?;
        let direct = a.direct.iter().map(|e| keys.expr(e));
        Ok(AggExpr {
            func,
            arg,
            second: a.second.as_ref().map(|e| self.expr(e)).transpose()?,
            distinct: a.distinct,
            order: self.sort_keys(&a.order)?,
            filter: a.filter.as_ref().map(|f| self.expr(f)).transpose()?,
            direct: direct.collect::<SqlResult<_>>()?,
        })
    }
}

/// The executor's aggregate for a `pg_proc` aggregate.
fn agg_func(a: &AggCall) -> SqlResult<AggFunc> {
    Ok(match AggFunc::named(a.name) {
        // `percentile_cont` and `percentile_disc` have two forms each.
        Some(AggFunc::Ordered(f)) if a.direct.iter().any(|e| takes_each(f, e)) => {
            AggFunc::Ordered(f.each())
        }
        Some(f) => f,
        None => {
            let what = format!("aggregate {} in the executor", a.name);
            return Err(SqlError::unsupported(&what));
        }
    })
}

/// Whether `e`, the direct argument of `f`, is an array of what `f` takes.
fn takes_each(f: Ordered, e: &Expr) -> bool {
    !f.is_rank() && types::element_type(e.ty().oid).is_some()
}
