//! `transformFuncCall` and `transformSubLink`: functions, aggregates and subqueries.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node, SubLink, SubLinkType};

use super::{Binder, Clause, inner, last_name, location, qualifier};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, Expr, SubqueryKind, Value};
use crate::resolve::{self};
use crate::types::{self, BOOL, SqlType, UNKNOWN, is_supported, type_name};

impl Binder<'_> {
    /// A window function call: its arguments are bound as ordinary expressions (so grouping
    /// errors are Postgres's), then the call is refused once analysis ends. The placeholder
    /// keeps the arguments and the aggregate's result type where it has one.
    fn window_call(&mut self, f: &FuncCall) -> SqlResult<Expr> {
        let args = f
            .args
            .iter()
            .map(|a| self.expr(a))
            .collect::<SqlResult<Vec<Expr>>>()?;
        let name = last_name(&f.funcname);
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let ty = match resolve::func(name, &inputs) {
            Ok(p) if is_supported(p.result) => SqlType::new(p.result),
            _ => SqlType::new(UNKNOWN),
        };
        self.refuse_later("window functions");
        Ok(Expr::Coalesce { args, ty })
    }

    /// Function calls, aggregates included.
    pub(crate) fn func_call(&mut self, f: &FuncCall) -> SqlResult<Expr> {
        if f.over.is_some() {
            return self.window_call(f);
        }
        if let Some(s) = qualifier(&f.funcname)
            && s != "pg_catalog"
        {
            return Err(self.err_at(
                SqlState::UNDEFINED_FUNCTION,
                format!("function {s}.{}() does not exist", last_name(&f.funcname)),
                f.location,
            ));
        }
        let name = last_name(&f.funcname).to_string();
        let pg = crate::pgcat::pg();
        let is_agg = pg
            .procs_by_name
            .get(name.as_str())
            .is_some_and(|v| v.iter().any(|&i| pg.procs[i].kind == b'a'));
        if is_agg {
            return self.aggregate(f, &name);
        }
        if !pg.procs_by_name.contains_key(name.as_str()) && pg.proc_names.contains(name.as_str()) {
            return Err(SqlError::unsupported(&format!("function {name}")));
        }
        if f.agg_star {
            // `f(*)` is `f()` to ParseFuncOrColumn: it must exist before it can be refused.
            resolve::func(&name, &[]).map_err(|mut e| {
                e.position = crate::error::char_position(self.sql, f.location);
                e
            })?;
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{name}(*) specified, but {name} is not an aggregate function"),
                f.location,
            ));
        }
        if f.agg_distinct {
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("DISTINCT specified, but {name} is not an aggregate function"),
                f.location,
            ));
        }
        let misuse = if f.agg_within_group {
            Some("WITHIN GROUP")
        } else if !f.agg_order.is_empty() {
            Some("ORDER BY")
        } else if f.agg_filter.is_some() {
            Some("FILTER")
        } else {
            None
        };
        if let Some(what) = misuse {
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{what} specified, but {name} is not an aggregate function"),
                f.location,
            ));
        }
        if f.func_variadic {
            return Err(SqlError::unsupported("VARIADIC"));
        }
        let mut args = Vec::with_capacity(f.args.len());
        for a in &f.args {
            if let Some(N::NamedArgExpr(_)) = inner(a) {
                return Err(SqlError::unsupported("named arguments"));
            }
            args.push(self.expr(a)?);
        }
        self.make_func(&name, args, f.location)
    }

    /// Resolves and coerces a plain function call.
    pub(crate) fn make_func(&mut self, name: &str, args: Vec<Expr>, loc: i32) -> SqlResult<Expr> {
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let pg = crate::pgcat::pg();
        let p = match resolve::func(name, &inputs) {
            Ok(p) => p,
            Err(mut e) => {
                let variadic = pg
                    .procs_by_name
                    .get(name)
                    .is_some_and(|v| v.iter().any(|&i| pg.procs[i].variadic != 0));
                if variadic && e.code == SqlState::UNDEFINED_FUNCTION {
                    return Err(SqlError::unsupported(&format!(
                        "the variadic function {name}"
                    )));
                }
                e.position = crate::error::char_position(self.sql, loc);
                return Err(e);
            }
        };
        let result = resolve::resolve_polymorphic(p.result, &inputs, &p.args)?;
        if !is_supported(result)
            || p.retset
            || p.args
                .iter()
                .any(|a| !is_supported(*a) && !types::is_polymorphic(*a) && *a != types::ANY)
        {
            return Err(SqlError::unsupported(&format!(
                "function {}",
                resolve::func_signature(name, &p.args)
            )));
        }
        let mut out = Vec::with_capacity(args.len());
        for (e, d) in args.into_iter().zip(&p.args) {
            let target = if types::is_polymorphic(*d) {
                resolve::resolve_polymorphic(*d, &inputs, &p.args)?
            } else if *d == types::ANY {
                e.ty().oid
            } else {
                *d
            };
            let e = if target == UNKNOWN {
                self.resolve_unknown_as_text(e)
            } else {
                e
            };
            let t = if target == UNKNOWN {
                e.ty()
            } else {
                SqlType::new(target)
            };
            out.push(self.coerce_implicit(e, t, loc)?);
        }
        Ok(Expr::Func {
            oid: p.oid,
            args: out,
            ty: SqlType::new(result),
        })
    }

    /// An aggregate call: bound in the current level's aggregate list.
    fn aggregate(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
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
        if !f.agg_order.is_empty() || f.agg_within_group {
            return Err(SqlError::unsupported(
                "ORDER BY and WITHIN GROUP in aggregates",
            ));
        }
        if f.args.len() > 1 {
            // Resolve first, so a call no aggregate matches fails as Postgres fails it.
            self.scope().in_agg = true;
            let args: SqlResult<Vec<Expr>> = f.args.iter().map(|a| self.expr(a)).collect();
            self.scope().in_agg = false;
            let inputs: Vec<u32> = args?.iter().map(|e| e.ty().oid).collect();
            resolve::func(name, &inputs).map_err(|mut e| {
                e.position = crate::error::char_position(self.sql, f.location);
                e
            })?;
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
        let p = resolve::func(name, &inputs).map_err(|mut e| {
            e.position = crate::error::char_position(self.sql, f.location);
            e
        })?;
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
                let e = if target == UNKNOWN {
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

    /// `transformSubLink`.
    pub(crate) fn sublink(&mut self, s: &SubLink) -> SqlResult<Expr> {
        let kind = SubLinkType::try_from(s.sub_link_type).unwrap_or(SubLinkType::Undefined);
        let Some(N::SelectStmt(sel)) = s.subselect.as_deref().and_then(inner) else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "subquery expected"));
        };
        let saved = self.clause;
        self.clause = Clause::Other;
        self.scopes.push(super::Scope::default());
        let bound = self.select_stmt(sel, None);
        let scope = self.scopes.pop().unwrap_or_default();
        self.clause = saved;
        let (rel, output) = bound?;
        let correlated = scope.outer_ref;
        match kind {
            SubLinkType::ExistsSublink => Ok(Expr::Subquery {
                kind: SubqueryKind::Exists,
                rel: Box::new(rel),
                ty: SqlType::new(BOOL),
                correlated,
            }),
            SubLinkType::ExprSublink => {
                if output.len() != 1 {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "subquery must return only one column",
                        s.location,
                    ));
                }
                Ok(Expr::Subquery {
                    kind: SubqueryKind::Scalar,
                    rel: Box::new(rel),
                    ty: output[0].ty,
                    correlated,
                })
            }
            SubLinkType::AnySublink | SubLinkType::AllSublink => {
                if output.len() != 1 {
                    let msg = if output.len() > 1 {
                        "subquery has too many columns"
                    } else {
                        "subquery has too few columns"
                    };
                    return Err(self.err_at(SqlState::SYNTAX_ERROR, msg, s.location));
                }
                let name = if s.oper_name.is_empty() {
                    "=".to_string()
                } else {
                    last_name(&s.oper_name).to_string()
                };
                let empty = Node::default();
                let test = self.expr(s.testexpr.as_deref().unwrap_or(&empty))?;
                let col = Expr::Col {
                    id: output[0].id,
                    ty: output[0].ty,
                };
                let Expr::Op { oid, args, ty } =
                    self.make_op(&name, Some(test), col, s.location)?
                else {
                    return Err(SqlError::new(
                        SqlState::INTERNAL_ERROR,
                        "operator did not bind",
                    ));
                };
                if ty.oid != BOOL {
                    return Err(self.err_at(
                        SqlState::DATATYPE_MISMATCH,
                        format!(
                            "row comparison operator must yield type boolean, not type {}",
                            type_name(ty.oid)
                        ),
                        s.location,
                    ));
                }
                let mut args = args;
                let right = args.pop().unwrap_or(Expr::Const {
                    value: Value::Null,
                    ty,
                    slot: None,
                });
                let left = args.pop().unwrap_or(Expr::Const {
                    value: Value::Null,
                    ty,
                    slot: None,
                });
                // The subquery's column may need a coercion to the operator's right type:
                // apply it inside the subquery by projecting.
                let rel = if right
                    == (Expr::Col {
                        id: output[0].id,
                        ty: output[0].ty,
                    }) {
                    rel
                } else {
                    let id = self.new_col("subquery", "?column?");
                    crate::ir::Rel::Project {
                        input: Box::new(rel),
                        exprs: vec![(id, right)],
                    }
                };
                if kind == SubLinkType::AllSublink {
                    return Err(SqlError::unsupported("ALL (subquery)"));
                }
                Ok(Expr::Subquery {
                    kind: SubqueryKind::Any {
                        arg: Box::new(left),
                        op: oid,
                    },
                    rel: Box::new(rel),
                    ty: SqlType::new(BOOL),
                    correlated,
                })
            }
            SubLinkType::ArraySublink => Err(SqlError::unsupported("ARRAY (subquery)")),
            _ => Err(SqlError::unsupported("this subquery form")),
        }
    }
}
