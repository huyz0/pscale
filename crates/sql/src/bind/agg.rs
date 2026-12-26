//! `transformAggregateCall`: aggregates and their `ORDER BY`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node};

use super::{Binder, Clause, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, ColId, Expr, SortKey};
use crate::resolve::{self};
use crate::types::{self, SqlType, UNKNOWN, is_supported};

impl Binder<'_> {
    /// An aggregate call: bound in the current level's aggregate list.
    pub(super) fn aggregate(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
        if let Some(msg) = self.clause.aggregate_error() {
            self.is_of_outer(f)?;
            return Err(self.err_at(SqlState::GROUPING_ERROR, msg, f.location));
        }
        if self.scope().in_agg {
            // Postgres finds the inner function first.
            let (args, names) = self.call_args(&f.args)?;
            let mut inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
            if f.agg_within_group {
                inputs.extend(self.keys_within(f)?);
            }
            let (p, _) = resolve::named_func(name, &inputs, &names)
                .map_err(|e| self.lookup_error(f, &args, e))?;
            if f.agg_within_group {
                let split = (args.len(), inputs.len() - args.len());
                self.check_split(f, p, split, &inputs)?;
            }
            return Err(self.err_at(
                SqlState::GROUPING_ERROR,
                "aggregate function calls cannot be nested",
                f.location,
            ));
        }
        self.agg_calls.push(f.location);
        let windows = self.window_calls.len();
        if f.agg_within_group {
            let e = self.within_group(f, name)?;
            self.no_windows_in(windows)?;
            return Ok(e);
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
        let filter = self.agg_filter(f);
        self.scope().in_agg = false;
        let filter = filter?;
        // `agg(*)` is `agg()`: only count has a zero-argument form, so the lookup below fails
        // for the rest as Postgres's does.
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let (p, _) = resolve::named_func(name, &inputs, &names)
            .map_err(|e| self.lookup_error(f, &args, e))?;
        if p.direct_args().is_some() {
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("WITHIN GROUP is required for ordered-set aggregate {name}"),
                f.location,
            ));
        }
        if !names.is_empty() {
            return Err(self.err_at(
                SqlState::FEATURE_NOT_SUPPORTED,
                "aggregates cannot use named arguments",
                f.location,
            ));
        }
        let is_vector = |t: &u32| matches!(*t, types::INT2VECTOR | types::OIDVECTOR);
        if p.result == types::ANYARRAY && inputs.iter().any(is_vector) {
            let given = resolve::func_signature(name, &inputs);
            return Err(SqlError::unsupported(&format!("aggregate {given}")));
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
                let (ty, loc) = (e.ty(), location(n));
                self.compared(ty, loc)?;
                self.ordered(ty, loc).map_err(|mut e| {
                    let detail = "Aggregates with DISTINCT must be able to sort their inputs.";
                    (e.detail, e.hint) = (Some(detail.into()), None);
                    e
                })?;
            }
        }
        self.no_windows_in(windows)?;
        let ty = self.of_same_rows(result, &args);
        let mut args = args.into_iter();
        let (arg, second) = (args.next(), args.next());
        let call = AggCall {
            oid: p.oid,
            name: p.name,
            arg,
            second,
            distinct: f.agg_distinct,
            order,
            filter,
            direct: Vec::new(),
            ty,
        };
        self.add_agg(call)
    }

    /// Fails if a window function was called since there were `before` such calls.
    fn no_windows_in(&self, before: usize) -> SqlResult<()> {
        self.window_calls.get(before).map_or(Ok(()), |&at| {
            Err(self.err_at(
                SqlState::GROUPING_ERROR,
                "aggregate function calls cannot contain window function calls",
                at,
            ))
        })
    }

    /// Refuses `f` if it is an aggregate of a query around this one, which may have it where this one
    /// may not. An error in its arguments comes first.
    fn is_of_outer(&mut self, f: &FuncCall) -> SqlResult<()> {
        let (args, _) = self.call_args(&f.args)?;
        self.reads_own(args.iter())
    }

    /// Postgres makes it an aggregate of the query whose columns it reads.
    fn reads_own<'a>(&self, exprs: impl Iterator<Item = &'a Expr>) -> SqlResult<()> {
        let mut read = Vec::new();
        exprs.for_each(|e| e.columns(&mut read));
        // `merge_action()` is no column of a query.
        if let Some((_, action)) = &self.merge_action {
            let mut its = Vec::new();
            action.columns(&mut its);
            read.retain(|id| !its.contains(id));
        }
        let own = |id: &ColId| {
            let items = self.scopes.last().map_or(&[][..], |s| &s.items);
            items.iter().flat_map(|i| &i.cols).any(|c| c.id == *id)
        };
        if read.is_empty() || read.iter().any(own) {
            return Ok(());
        }
        Err(SqlError::unsupported("an aggregate of an outer query"))
    }

    /// An aggregate's `FILTER`.
    pub(super) fn agg_filter(&mut self, f: &FuncCall) -> SqlResult<Option<Expr>> {
        let Some(n) = f.agg_filter.as_deref() else {
            return Ok(None);
        };
        let saved = std::mem::replace(&mut self.clause, Clause::Filter);
        let e = self.expr(n);
        let e = e.and_then(|e| self.coerce_boolean(e, "FILTER", location(n)));
        self.clause = saved;
        e.map(Some)
    }

    /// `call` as an expression: one of this level's aggregates, or the one there that is it.
    pub(super) fn add_agg(&mut self, call: AggCall) -> SqlResult<Expr> {
        let ty = call.ty;
        self.reads_own(call.exprs())?;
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
    pub(super) fn agg_argument(&mut self, e: Expr, d: u32, f: &FuncCall) -> SqlResult<Expr> {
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
                let (descending, nulls_first) = self.sort_order(by, expr.ty())?;
                if !keys.iter().any(|k: &SortKey| self.same(&k.expr, &expr)) {
                    keys.push(SortKey {
                        expr,
                        descending,
                        nulls_first,
                    });
                }
            }
            Ok(())
        };
        let bound = bind();
        self.scope().in_agg = false;
        bound.map(|()| keys)
    }
}
