//! `transformFuncCall` and `transformSubLink`: functions, aggregates and subqueries.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node, SubLink, SubLinkType};

use super::named_cast::{cast_by_name, no_cast_by_name};
use super::{Binder, Clause, inner, last_name, location, notation, qualifier, sets};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, Expr, SubqueryKind, Value};
use crate::resolve::{self, Ctx};
use crate::types::{self, BOOL, SqlType, UNKNOWN, is_supported, type_name};

impl Binder<'_> {
    /// `get_namespace_oid`: Postgres's `3F000` for a schema that does not exist.
    pub(super) fn known_schema(&self, schema: &str, location: i32) -> SqlResult<()> {
        if self.catalog.schema_exists(schema) {
            return Ok(());
        }
        Err(self.err_at(
            SqlState::INVALID_SCHEMA_NAME,
            format!("schema \"{schema}\" does not exist"),
            location,
        ))
    }

    /// A failed function lookup, placed at the call; an aggregate call with several ORDER BY
    /// keys gets ParseFuncOrColumn's hint that the ORDER BY may be misplaced.
    pub(super) fn lookup_error(&self, f: &FuncCall, mut e: SqlError) -> SqlError {
        e.position = crate::error::char_position(self.sql, f.location);
        if e.code == SqlState::UNDEFINED_FUNCTION && f.agg_order.len() > 1 && !f.agg_within_group {
            e.hint = Some(
                "No aggregate function matches the given name and argument types. Perhaps you misplaced ORDER BY; ORDER BY must appear after all regular arguments of the aggregate."
                    .into(),
            );
        }
        e
    }

    /// A window function call: its arguments are bound as ordinary expressions (so grouping
    /// errors are Postgres's), then the call is refused once analysis ends. The placeholder
    /// keeps the arguments and the aggregate's result type where it has one.
    fn window_call(&mut self, f: &FuncCall) -> SqlResult<Expr> {
        let before = self.window_calls.len();
        let sets = self.set_calls.len();
        let (args, names) = self.call_args(&f.args)?;
        self.no_sets_in(
            sets,
            "window function calls cannot contain set-returning function calls",
        )?;
        let name = last_name(&f.funcname);
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let p = resolve::window_func(name, &inputs, &names).map_err(|e| self.lookup_error(f, e))?;
        if p.kind != b'w' && p.kind != b'a' {
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!(
                    "OVER specified, but {name} is not a window function nor an aggregate function"
                ),
                f.location,
            ));
        }
        // ParseFuncOrColumn's refusals for a window call, in its order.
        let agg = p.kind == b'a';
        let refusal = if f.agg_distinct {
            Some("DISTINCT is not implemented for window functions")
        } else if agg && args.is_empty() && !f.agg_star {
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{name}(*) must be used to call a parameterless aggregate function"),
                f.location,
            ));
        } else if !f.agg_order.is_empty() {
            Some("aggregate ORDER BY is not implemented for window functions")
        } else if !agg && f.agg_filter.is_some() {
            Some("FILTER is not implemented for non-aggregate window functions")
        } else {
            None
        };
        if let Some(msg) = refusal {
            return Err(self.err_at(SqlState::FEATURE_NOT_SUPPORTED, msg, f.location));
        }
        // transformWindowFuncCall.
        if let Some(&inner_loc) = self.window_calls.get(before) {
            return Err(self.err_at(
                SqlState::WINDOWING_ERROR,
                "window function calls cannot be nested",
                inner_loc,
            ));
        }
        if let Some(msg) = self.clause.window_error() {
            return Err(self.err_at(SqlState::WINDOWING_ERROR, msg, f.location));
        }
        let ty = match resolve::resolve_polymorphic(p.result, &inputs, &p.args) {
            Ok(r) if is_supported(r) => SqlType::new(r),
            _ => SqlType::new(UNKNOWN),
        };
        self.window_calls.push(f.location);
        self.refuse_later("window functions");
        Ok(Expr::Coalesce { args, ty })
    }

    /// A window function's name called without `OVER`: ParseFuncOrColumn looks it up first
    /// (an unknown signature is `42883`), then refuses a window function, or a
    /// hypothetical-set aggregate of the same name called without `WITHIN GROUP`.
    fn window_without_over(
        &self,
        name: &str,
        (args, names): (&[Expr], &[&str]),
        loc: i32,
        agg: bool,
    ) -> SqlError {
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let message = match resolve::window_func(name, &inputs, names) {
            Ok(p) if p.kind == b'w' => format!("window function {name} requires an OVER clause"),
            Err(mut e) if !agg => {
                e.position = crate::error::char_position(self.sql, loc);
                return e;
            }
            _ => format!("WITHIN GROUP is required for ordered-set aggregate {name}"),
        };
        self.err_at(SqlState::WRONG_OBJECT_TYPE, message, loc)
    }

    /// No function called `name` takes these arguments.
    fn no_function(&self, name: &str, args: &[Expr], names: &[&str], loc: i32) -> SqlError {
        let types: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let call = resolve::call_signature(name, &types, names);
        let e = format!("function {call} does not exist");
        self.err_at(SqlState::UNDEFINED_FUNCTION, e, loc)
            .with_hint("No function matches the given name and argument types. You might need to add explicit type casts.")
    }

    /// Function calls, aggregates included.
    pub(crate) fn func_call(&mut self, f: &FuncCall) -> SqlResult<Expr> {
        if f.over.is_some() {
            return self.window_call(f);
        }
        if let Some(s) = qualifier(&f.funcname)
            && s != "pg_catalog"
        {
            // No function lives outside pg_catalog: the schema must exist, then the call
            // fails as an unmatched one, named with its argument types.
            self.known_schema(s, f.location)?;
            let (args, names) = self.call_args(&f.args)?;
            let name = format!("{s}.{}", last_name(&f.funcname));
            return Err(self.no_function(&name, &args, &names, f.location));
        }
        let name = last_name(&f.funcname).to_string();
        let pg = crate::pgcat::pg();
        let kinds = |k: u8| {
            pg.procs_by_name
                .get(name.as_str())
                .is_some_and(|v| v.iter().any(|&i| pg.procs[i].kind == k))
        };
        // `rank` and its kin are both window functions and hypothetical-set aggregates: only
        // WITHIN GROUP makes them aggregates.
        let window = kinds(b'w');
        if kinds(b'a') && !(window && !f.agg_within_group) {
            return self.aggregate(f, &name);
        }
        if f.agg_star && !window {
            // `f(*)` is `f()` to ParseFuncOrColumn: it must exist before it can be refused.
            resolve::func(&name, &[]).map_err(|e| self.lookup_error(f, e))?;
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{name}(*) specified, but {name} is not an aggregate function"),
                f.location,
            ));
        }
        // transformFuncCall binds the arguments before ParseFuncOrColumn looks the name up.
        let sets = self.set_calls.len();
        let (mut args, names) = self.call_args(&f.args)?;
        let plain = !f.agg_distinct
            && !f.agg_within_group
            && f.agg_order.is_empty()
            && f.agg_filter.is_none()
            && !f.func_variadic
            && names.is_empty();
        if plain
            && let [arg] = &args[..]
            && let Some(ty) = cast_by_name(&name, arg)
        {
            let arg = args.remove(0);
            let e = self.coerce(arg, SqlType::new(ty), Ctx::Explicit, f.location)?;
            return e.ok_or_else(|| SqlError::internal("a cast that is not there"));
        }
        let unlisted =
            !pg.procs_by_name.contains_key(name.as_str()) && pg.proc_names.contains(name.as_str());
        if unlisted {
            return Err(match plain && no_cast_by_name(&name, &args) {
                true => self.no_function(&name, &args, &names, f.location),
                false => SqlError::unsupported(&format!("function {name}")),
            });
        }
        if window && !f.agg_within_group {
            return Err(self.window_without_over(&name, (&args, &names), f.location, kinds(b'a')));
        }
        let misuse = if f.agg_distinct {
            Some("DISTINCT")
        } else if f.agg_within_group {
            Some("WITHIN GROUP")
        } else if !f.agg_order.is_empty() {
            Some("ORDER BY")
        } else if f.agg_filter.is_some() {
            Some("FILTER")
        } else {
            None
        };
        if let Some(what) = misuse {
            // Only a function that exists is misused: an unknown name is 42883 first. Under
            // WITHIN GROUP the ordering expressions are arguments too.
            let mut inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
            if f.agg_within_group {
                for o in &f.agg_order {
                    if let Some(N::SortBy(sb)) = inner(o)
                        && let Some(n) = sb.node.as_deref()
                    {
                        inputs.push(self.expr(n)?.ty().oid);
                    }
                }
            }
            resolve::func(&name, &inputs).map_err(|e| self.lookup_error(f, e))?;
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{what} specified, but {name} is not an aggregate function"),
                f.location,
            ));
        }
        // Messages name a function as the call does.
        let shown = match qualifier(&f.funcname) {
            Some(schema) => format!("{schema}.{name}"),
            None => name,
        };
        let variadic = match f.args.last() {
            Some(a) if f.func_variadic => Some(location(a)),
            _ => None,
        };
        self.make_func(&shown, args, &names, (f.location, sets), variadic)
    }

    /// Resolves and coerces a plain function call, whose last arguments have these names;
    /// `loc` is the call's place, `sets` how many calls that give rows came before it, and
    /// `variadic` is where the last one is if that is `VARIADIC`.
    pub(crate) fn make_func(
        &mut self,
        name: &str,
        args: Vec<Expr>,
        names: &[&str],
        (loc, sets): (i32, usize),
        variadic: Option<i32>,
    ) -> SqlResult<Expr> {
        let mut inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let found = match variadic {
            None => resolve::named_func(name, &inputs, names),
            Some(_) => resolve::variadic_func(name, &inputs, names),
        };
        let (p, at) = match found {
            Ok(found) => found,
            Err(mut e) => {
                e.position = crate::error::char_position(self.sql, loc);
                return Err(e);
            }
        };
        // An array of any type in the place of values of any types.
        let spread = variadic.filter(|_| p.variadic == types::ANY);
        if let Some(at) = spread
            && (inputs.last()).is_none_or(|t| types::element_type(*t).is_none())
        {
            return Err(self.err_at(
                SqlState::DATATYPE_MISMATCH,
                "VARIADIC argument must be an array",
                at,
            ));
        }
        // An array is given as one, or is the default.
        let array = variadic.is_some() || args.len() < p.args.len();
        let args = notation::ordered(p, args, &at);
        if args.len() != inputs.len() || !names.is_empty() {
            inputs = args.iter().map(|e| e.ty().oid).collect();
        }
        let declared = p.args_of(inputs.len(), array);
        let result = resolve::resolve_polymorphic(p.result, &inputs, &declared)?;
        if !is_supported(result)
            || p.retset && !sets::is_known(p.oid)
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
        for (e, d) in args.into_iter().zip(&*declared) {
            let target = if types::is_polymorphic(*d) {
                resolve::resolve_polymorphic(*d, &inputs, &declared)?
            } else if *d == types::ANY {
                e.ty().oid
            } else {
                *d
            };
            // A parameter that nothing gives a type is refused once the statement is bound.
            if *d == types::ANY && self.leave_untyped(&e) {
                out.push(e);
                continue;
            }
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
        if p.gathers().is_some() && !array {
            let values = out.split_off(p.args.len() - 1);
            out.push(Expr::Array {
                form: ArrayForm::Build { nested: false },
                args: values,
                ty: SqlType::new(p.args[p.args.len() - 1]),
            });
        }
        let (oid, args, ty) = (p.oid, out, SqlType::new(result));
        if p.retset {
            return self.set_call(p, args, ty, loc, sets);
        }
        Ok(match spread {
            None => Expr::Func { oid, args, ty },
            Some(_) => Expr::Array {
                form: ArrayForm::Variadic(oid),
                args,
                ty,
            },
        })
    }

    /// `transformSubLink`.
    pub(crate) fn sublink(&mut self, s: &SubLink) -> SqlResult<Expr> {
        if self.clause == Clause::Default {
            return Err(self.err_at(
                SqlState::FEATURE_NOT_SUPPORTED,
                "cannot use subquery in DEFAULT expression",
                s.location,
            ));
        }
        let kind = SubLinkType::try_from(s.sub_link_type).unwrap_or(SubLinkType::Undefined);
        let Some(N::SelectStmt(sel)) = s.subselect.as_deref().and_then(inner) else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "subquery expected"));
        };
        let saved = self.clause;
        self.clause = Clause::Other;
        self.scopes.push(super::Scope::default());
        let sets = self.set_calls.len();
        let bound = self.select_stmt(sel, false);
        self.set_calls.truncate(sets);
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
                // A row on the left compares column by column (make_row_comparison_op).
                if let Some(N::RowExpr(r)) = s.testexpr.as_deref().and_then(inner) {
                    if r.args.len() == output.len() {
                        return Err(SqlError::unsupported("row constructors"));
                    }
                    let msg = if output.len() > r.args.len() {
                        "subquery has too many columns"
                    } else {
                        "subquery has too few columns"
                    };
                    return Err(self.err_at(SqlState::SYNTAX_ERROR, msg, s.location));
                }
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
            SubLinkType::ArraySublink => self.array_of(rel, correlated, s.location),
            _ => Err(SqlError::unsupported("this subquery form")),
        }
    }
}
