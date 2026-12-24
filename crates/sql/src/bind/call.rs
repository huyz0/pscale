//! `transformFuncCall`: functions and aggregates.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CoercionForm, FuncCall};

use super::named_cast::{cast_by_name, no_cast_by_name};
use super::{Binder, inner, last_name, location, notation, qualifier, sets};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, CastKind, Expr, Form, Value};
use crate::resolve::{self, Ctx};
use crate::types::{self, SqlType, UNKNOWN, is_supported};

fn types_of(args: &[Expr]) -> Vec<u32> {
    args.iter().map(|e| e.ty().oid).collect()
}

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
        let mut inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        if f.agg_within_group {
            inputs.extend(self.keys_within(f)?);
        }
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
        let misused = match (p.direct_args().is_some(), f.agg_within_group) {
            (true, false) => Some(format!(
                "WITHIN GROUP is required for ordered-set aggregate {name}"
            )),
            (false, true) if agg => Some(format!(
                "{name} is not an ordered-set aggregate, so it cannot have WITHIN GROUP"
            )),
            (false, true) => Some(format!("window function {name} cannot have WITHIN GROUP")),
            _ => None,
        };
        if let Some(message) = misused {
            return Err(self.err_at(SqlState::WRONG_OBJECT_TYPE, message, f.location));
        }
        if f.agg_within_group {
            return Err(self.err_at(
                SqlState::FEATURE_NOT_SUPPORTED,
                format!("OVER is not supported for ordered-set aggregate {name}"),
                f.location,
            ));
        }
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

    /// The types of the keys of `WITHIN GROUP`, which are arguments too.
    pub(super) fn keys_within(&mut self, f: &FuncCall) -> SqlResult<Vec<u32>> {
        let mut types = Vec::with_capacity(f.agg_order.len());
        for o in &f.agg_order {
            if let Some(N::SortBy(by)) = inner(o)
                && let Some(n) = by.node.as_deref()
            {
                types.push(self.expr(n)?.ty().oid);
            }
        }
        Ok(types)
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
    fn no_function(&self, name: &str, types: &[u32], names: &[&str], loc: i32) -> SqlError {
        let call = resolve::call_signature(name, types, names);
        let e = format!("function {call} does not exist");
        self.err_at(SqlState::UNDEFINED_FUNCTION, e, loc)
            .with_hint("No function matches the given name and argument types. You might need to add explicit type casts.")
    }

    /// Function calls, aggregates included.
    pub(crate) fn func_call(&mut self, f: &FuncCall) -> SqlResult<Expr> {
        if f.over.is_some() {
            return self.window_call(f);
        }
        let pg = crate::pgcat::pg();
        let (schema, name) = (qualifier(&f.funcname), last_name(&f.funcname));
        // No function has a point in its name, which would be taken for a schema's.
        if !schema.map_or(!name.contains('.'), |s| pg.has_func(s, name)) {
            // It is not there: the schema must exist, then the call fails as an unmatched one,
            // named with its argument types.
            if let Some(s) = schema {
                self.known_schema(s, f.location)?;
            }
            let (args, names) = self.call_args(&f.args)?;
            let mut types = types_of(&args);
            if f.agg_within_group {
                types.extend(self.keys_within(f)?);
            }
            let name = schema.map_or(name.to_string(), |s| format!("{s}.{name}"));
            return Err(self.no_function(&name, &types, &names, f.location));
        }
        let name = name.to_string();
        let kinds = |k: u8| {
            pg.procs_by_name
                .get(name.as_str())
                .is_some_and(|v| v.iter().any(|&i| pg.procs[i].kind == k))
        };
        // `rank` and its kin are both window functions and hypothetical-set aggregates: only
        // WITHIN GROUP makes them aggregates.
        let window = kinds(b'w');
        if kinds(b'a') && !(window && !f.agg_within_group) {
            // With its schema, where a function of that name is in each.
            let name = match schema {
                Some(s) => format!("{s}.{name}"),
                None => name,
            };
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
            let digits = matches!(
                arg,
                Expr::Const {
                    value: Value::Numeric(_),
                    ..
                }
            );
            let e = self.coerce(arg, SqlType::new(ty), Ctx::Explicit, f.location)?;
            let e = e.ok_or_else(|| SqlError::internal("a cast that is not there"))?;
            // Where a function does it, it is a call of that.
            let call = match &e {
                Expr::Cast { kind, .. } => matches!(kind, CastKind::Func(_)) || digits,
                _ => false,
            };
            return Ok(match pg.types_by_name.get_key_value(name.as_str()) {
                Some((name, _)) if call => e.written(Form::Called(name)),
                _ => e,
            });
        }
        let unlisted =
            !pg.procs_by_name.contains_key(name.as_str()) && pg.proc_names.contains(name.as_str());
        if unlisted {
            return Err(match plain && no_cast_by_name(&name, &args) {
                true => self.no_function(&name, &types_of(&args), &names, f.location),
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
                inputs.extend(self.keys_within(f)?);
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
        let words = f.funcformat == CoercionForm::CoerceSqlSyntax as i32;
        let call = self.make_func(&shown, args, &names, (f.location, sets), variadic)?;
        Ok(if words {
            call.written(Form::Words)
        } else {
            call
        })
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
        let form = match args.len() < p.args.len() || !names.is_empty() {
            true => Form::Given(at.as_slice().into(), args.len() - names.len()),
            false => Form::Plain,
        };
        let args = notation::ordered(p, args, &at);
        if args.len() != inputs.len() || !names.is_empty() {
            inputs = args.iter().map(|e| e.ty().oid).collect();
        }
        let declared = p.args_of(inputs.len(), array);
        let is_vector = |t: &u32| matches!(*t, types::INT2VECTOR | types::OIDVECTOR);
        if p.result == types::ANYARRAY && inputs.iter().any(is_vector) {
            // Postgres gives such a function's array out as an `int2vector`.
            let given = resolve::func_signature(name, &inputs);
            return Err(SqlError::unsupported(&format!("function {given}")));
        }
        let args = self.as_arrays(args, &declared, loc)?;
        inputs = types_of(&args);
        let result = resolve::resolve_polymorphic(p.result, &inputs, &declared)?;
        // One that gives a single record is an item of `FROM` as one that gives several.
        let gives_rows = p.retset || sets::is_record(p.oid);
        let known = gives_rows && sets::is_known(p.oid, self.clause);
        if !is_supported(result) && !known
            || gives_rows && !known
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
        if gives_rows {
            return self.set_call(p, args, ty, loc, sets);
        }
        Ok(match spread {
            None => Expr::Func {
                oid,
                args,
                ty,
                form,
            },
            Some(_) => Expr::Array {
                form: ArrayForm::Variadic(oid),
                args,
                ty,
            },
        })
    }
}
