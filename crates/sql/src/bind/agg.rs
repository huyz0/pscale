//! `transformAggregateCall`: aggregates, their `ORDER BY` and `WITHIN GROUP`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node};

use super::{Binder, Clause, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, Expr, SortKey};
use crate::resolve::{self};
use crate::types::{self, SqlType, UNKNOWN, is_supported};

impl Binder<'_> {
    /// An aggregate call: bound in the current level's aggregate list.
    pub(super) fn aggregate(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
        if let Some(msg) = self.clause.aggregate_error() {
            return Err(self.err_at(SqlState::GROUPING_ERROR, msg, f.location));
        }
        if self.scope().in_agg {
            // Postgres finds the inner function first.
            let (args, names) = self.call_args(&f.args)?;
            let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
            resolve::named_func(name, &inputs, &names).map_err(|e| self.lookup_error(f, e))?;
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
        self.scope().in_agg = true;
        let sets = self.set_calls.len();
        let (args, names) = match self.call_args(&f.args) {
            Ok(args) => args,
            Err(e) => {
                self.scope().in_agg = false;
                return Err(e);
            }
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
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let (p, _) =
            resolve::named_func(name, &inputs, &names).map_err(|e| self.lookup_error(f, e))?;
        if !names.is_empty() {
            return Err(self.err_at(
                SqlState::FEATURE_NOT_SUPPORTED,
                "aggregates cannot use named arguments",
                f.location,
            ));
        }
        let result = resolve::resolve_polymorphic(p.result, &inputs, &p.args)?;
        for d in p.args.iter().filter(|d| types::is_polymorphic(**d)) {
            resolve::resolve_polymorphic(*d, &inputs, &p.args)?;
        }
        if !is_supported(result) {
            return Err(SqlError::unsupported(&format!(
                "aggregate {}",
                resolve::func_signature(name, &p.args)
            )));
        }
        if args.len() > 2 {
            return Err(SqlError::unsupported(&format!(
                "{name} with several arguments"
            )));
        }
        let given = args.clone();
        let args = args
            .into_iter()
            .zip(&p.args)
            .map(|(e, &d)| self.agg_argument(e, d, f))
            .collect::<SqlResult<Vec<Expr>>>()?;
        let order = self.agg_order(f, &p.args, &given, &args)?;
        self.no_sets_in(
            sets,
            "aggregate function calls cannot contain set-returning function calls",
        )?;
        if f.agg_distinct {
            for (e, n) in args.iter().zip(&f.args) {
                self.compared(e.ty().oid, location(n))?;
            }
        }
        let mut args = args.into_iter();
        let (arg, second) = (args.next(), args.next());
        let ty = SqlType::new(result);
        let call = AggCall {
            oid: p.oid,
            name: p.name,
            arg,
            second,
            distinct: f.agg_distinct,
            order,
            filter,
            ty,
        };
        let scope = self.scope();
        let index = match scope
            .aggs
            .iter()
            .position(|a| *a == call && !call.is_volatile())
        {
            Some(i) => i,
            None => {
                scope.aggs.push(call);
                scope.aggs.len() - 1
            }
        };
        Ok(Expr::Agg { index, ty })
    }

    /// An argument as the declared type `d` takes it.
    fn agg_argument(&mut self, e: Expr, d: u32, f: &FuncCall) -> SqlResult<Expr> {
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
        self.coerce_implicit(e, SqlType::new(t), f.location)
    }

    /// An aggregate's `ORDER BY`. A key that is one of the arguments as `given` is sorted on as
    /// the function takes it, in `args`; with DISTINCT every key must be one.
    fn agg_order(
        &mut self,
        f: &FuncCall,
        declared: &[u32],
        given: &[Expr],
        args: &[Expr],
    ) -> SqlResult<Vec<SortKey>> {
        self.scope().in_agg = true;
        let mut keys = Vec::with_capacity(f.agg_order.len());
        let mut bind = || {
            for o in &f.agg_order {
                let Some(N::SortBy(by)) = inner(o) else {
                    continue;
                };
                let empty = Node::default();
                let n = by.node.as_deref().unwrap_or(&empty);
                let key = self.expr(n)?;
                // What had no type is another value once it has the declared one: a literal is
                // no longer what the key writes, and a parameter is that with its new type.
                let taken = (given.iter().zip(args).zip(declared)).position(|((g, a), d)| {
                    let typed = matches!(g, Expr::Param { .. }) || *d != types::ANY;
                    let as_taken = g.ty().oid == UNKNOWN && typed;
                    self.same(if as_taken { a } else { g }, &key)
                });
                let expr = match taken {
                    Some(i) => args[i].clone(),
                    None if f.agg_distinct => {
                        return Err(self.err_at(
                            SqlState::INVALID_COLUMN_REFERENCE,
                            "in an aggregate with DISTINCT, ORDER BY expressions must appear in argument list",
                            location(n),
                        ));
                    }
                    None => self.resolve_unknown_as_text(key),
                };
                let (descending, nulls_first) = self.sort_order(by, expr.ty().oid)?;
                keys.push(SortKey {
                    expr,
                    descending,
                    nulls_first,
                });
            }
            Ok(())
        };
        let bound = bind();
        self.scope().in_agg = false;
        bound.map(|()| keys)
    }

    /// `WITHIN GROUP` on an aggregate of the subset: a plain aggregate cannot take it.
    pub(super) fn within_group(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
        let pg = crate::pgcat::pg();
        let plain = pg.procs_by_name.get(name).is_some_and(|v| {
            v.iter()
                .all(|&i| pg.procs[i].kind != b'a' || pg.procs[i].variadic == 0)
        });
        if !plain {
            return Err(SqlError::unsupported("WITHIN GROUP in aggregates"));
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
