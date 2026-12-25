//! Aggregates as the executor's.

use pscale_exec::expr::{AggExpr, AggFunc, Ordered};

use super::lower::Lowerer;
use crate::error::{SqlError, SqlResult};
use crate::ir::{AggCall, Expr};
use crate::types;

impl Lowerer<'_> {
    /// `a` over the columns of the grouping's input, and the direct arguments over its `keys`.
    pub(super) fn aggregate(&self, a: &AggCall, keys: &Lowerer<'_>) -> SqlResult<AggExpr> {
        let func = agg_func(a)?;
        let arg = a.arg.as_ref().map(|e| self.expr(e)).transpose()?;
        if func != AggFunc::CountStar && arg.is_none() {
            return Err(SqlError::internal("an aggregate without its argument"));
        }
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
    if a.arg.is_none() {
        return Ok(AggFunc::CountStar);
    }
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
