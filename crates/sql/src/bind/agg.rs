//! `transformAggregateCall`: aggregates, their `ORDER BY` and `WITHIN GROUP`.

use pg_query::protobuf::FuncCall;
use pg_query::protobuf::node::Node as N;

use super::{Binder, Clause, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, Expr};
use crate::resolve::{self};
use crate::types::{self, SqlType, UNKNOWN, is_supported};

impl Binder<'_> {
    /// An aggregate call: bound in the current level's aggregate list.
    pub(super) fn aggregate(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
        if let Some(msg) = self.clause.aggregate_error() {
            return Err(self.err_at(SqlState::GROUPING_ERROR, msg, f.location));
        }
        if self.scope().in_agg {
            return Err(self.err_at(
                SqlState::GROUPING_ERROR,
                "aggregate function calls cannot be nested",
                f.location,
            ));
        }
        self.agg_calls.push(f.location);
        if f.agg_within_group {
            return self.within_group(f, name);
        }
        if f.args.len() > 1 {
            // Resolve first, so a call no aggregate matches fails as Postgres fails it.
            self.scope().in_agg = true;
            let args: SqlResult<Vec<Expr>> = f.args.iter().map(|a| self.expr(a)).collect();
            self.scope().in_agg = false;
            let inputs: Vec<u32> = args?.iter().map(|e| e.ty().oid).collect();
            resolve::func(name, &inputs).map_err(|e| self.lookup_error(f, e))?;
            // transformAggregateCall binds the ORDER BY only once the aggregate is found.
            if !f.agg_order.is_empty() {
                self.agg_order(f)?;
            }
            return Err(SqlError::unsupported(&format!(
                "{name} with several arguments"
            )));
        }
        self.scope().in_agg = true;
        let arg = match f.args.first() {
            Some(a) => match self.expr(a) {
                Ok(e) => Some(e),
                Err(e) => {
                    self.scope().in_agg = false;
                    return Err(e);
                }
            },
            None => None,
        };
        let saved = self.clause;
        let filter = match f.agg_filter.as_deref() {
            Some(fl) => {
                self.clause = Clause::Filter;
                let r = self
                    .expr(fl)
                    .and_then(|e| self.coerce_boolean(e, "FILTER", location(fl)));
                self.clause = saved;
                match r {
                    Ok(e) => Some(e),
                    Err(e) => {
                        self.scope().in_agg = false;
                        return Err(e);
                    }
                }
            }
            None => None,
        };
        self.scope().in_agg = false;
        // `agg(*)` is `agg()`: only count has a zero-argument form, so the lookup below fails
        // for the rest as Postgres's does.
        let inputs: Vec<u32> = arg.iter().map(|e| e.ty().oid).collect();
        let p = resolve::func(name, &inputs).map_err(|e| self.lookup_error(f, e))?;
        if !f.agg_order.is_empty() {
            self.agg_order(f)?;
        }
        let result = resolve::resolve_polymorphic(p.result, &inputs, &p.args)?;
        if !is_supported(result) {
            return Err(SqlError::unsupported(&format!(
                "aggregate {}",
                resolve::func_signature(name, &p.args)
            )));
        }
        let arg = match arg {
            Some(e) => {
                let d = p.args[0];
                let target = if d == types::ANY || types::is_polymorphic(d) {
                    e.ty().oid
                } else {
                    d
                };
                // A parameter that nothing gives a type is refused once the statement is bound.
                // (DISTINCT makes one text to compare it.)
                let keep = d == types::ANY && !f.agg_distinct && self.leave_untyped(&e);
                let e = if target == UNKNOWN && !keep {
                    self.resolve_unknown_as_text(e)
                } else {
                    e
                };
                let t = SqlType::new(e.ty().oid).oid;
                let t = if target == UNKNOWN { t } else { target };
                Some(self.coerce_implicit(e, SqlType::new(t), f.location)?)
            }
            None => None,
        };
        let ty = SqlType::new(result);
        let call = AggCall {
            oid: p.oid,
            name: p.name,
            arg,
            distinct: f.agg_distinct,
            filter,
            ty,
        };
        let scope = self.scope();
        let index = match scope.aggs.iter().position(|a| *a == call) {
            Some(i) => i,
            None => {
                scope.aggs.push(call);
                scope.aggs.len() - 1
            }
        };
        Ok(Expr::Agg { index, ty })
    }

    /// An aggregate's `ORDER BY`: bound for its errors (with DISTINCT, each key must be an
    /// argument, as transformAggregateCall requires), then refused once analysis ends.
    pub(super) fn agg_order(&mut self, f: &FuncCall) -> SqlResult<()> {
        self.scope().in_agg = true;
        let r = (|| {
            let args = f
                .args
                .iter()
                .map(|a| self.expr(a))
                .collect::<SqlResult<Vec<Expr>>>()?;
            for o in &f.agg_order {
                let Some(N::SortBy(sb)) = inner(o) else {
                    continue;
                };
                let Some(n) = sb.node.as_deref() else {
                    continue;
                };
                let key = self.expr(n)?;
                if f.agg_distinct && !args.contains(&key) {
                    return Err(self.err_at(
                        SqlState::INVALID_COLUMN_REFERENCE,
                        "in an aggregate with DISTINCT, ORDER BY expressions must appear in argument list",
                        location(n),
                    ));
                }
            }
            Ok(())
        })();
        self.scope().in_agg = false;
        r?;
        self.refuse_later("ORDER BY and WITHIN GROUP in aggregates");
        Ok(())
    }

    /// `WITHIN GROUP` on an aggregate of the subset: a plain aggregate cannot take it.
    pub(super) fn within_group(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
        let pg = crate::pgcat::pg();
        let plain = pg.procs_by_name.get(name).is_some_and(|v| {
            v.iter()
                .all(|&i| pg.procs[i].kind != b'a' || pg.procs[i].variadic == 0)
        });
        if !plain {
            return Err(SqlError::unsupported(
                "ORDER BY and WITHIN GROUP in aggregates",
            ));
        }
        // ParseFuncOrColumn resolves the direct and the ordering arguments together.
        let mut inputs = Vec::new();
        self.scope().in_agg = true;
        let bound = (|| {
            for a in &f.args {
                inputs.push(self.expr(a)?.ty().oid);
            }
            for o in &f.agg_order {
                if let Some(N::SortBy(sb)) = inner(o)
                    && let Some(n) = sb.node.as_deref()
                {
                    inputs.push(self.expr(n)?.ty().oid);
                }
            }
            Ok::<(), SqlError>(())
        })();
        self.scope().in_agg = false;
        bound?;
        resolve::func(name, &inputs).map_err(|e| self.lookup_error(f, e))?;
        Err(self.err_at(
            SqlState::WRONG_OBJECT_TYPE,
            format!("{name} is not an ordered-set aggregate, so it cannot have WITHIN GROUP"),
            f.location,
        ))
    }
}
