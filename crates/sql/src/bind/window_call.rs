//! `transformWindowFuncCall`: a call with `OVER`.

use pg_query::protobuf::{FuncCall, WindowDef};

use super::window::Named;
use super::{Binder, last_name};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, WindowCall};
use crate::pgcat::ProcRow;
use crate::resolve;
use crate::types::{self, SqlType, is_supported};

impl Binder<'_> {
    /// A window function call: one of this level's, whose window is bound once the query's
    /// other clauses are.
    pub(super) fn window_call(&mut self, f: &FuncCall, over: &WindowDef) -> SqlResult<Expr> {
        let before = self.window_calls.len();
        let sets = self.set_calls.len();
        let (args, names) = self.call_args(&f.args)?;
        let name = last_name(&f.funcname);
        let mut inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        if f.agg_within_group {
            inputs.extend(self.keys_within(f)?);
        }
        // ParseFuncOrColumn binds the filter before it looks the name up.
        let filter = self.agg_filter(f)?;
        let p = resolve::window_func(name, &inputs, &names)
            .map_err(|e| self.lookup_error(f, &args, e))?;
        self.check_over(f, p, name)?;
        let result = resolve::resolve_polymorphic(p.result, &inputs, &p.args)?;
        let args = self.window_args(f, p, args, &inputs)?;
        self.check_form(f, p.kind == b'a', name)?;
        self.no_sets_in(
            sets,
            "window function calls cannot contain set-returning function calls",
        )?;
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
        let window = self.window_of(over)?;
        self.window_calls.push(f.location);
        if !is_supported(result) || args.len() > 2 && p.kind == b'a' {
            return Err(SqlError::unsupported(&format!(
                "window function {}",
                resolve::func_signature(name, &p.args)
            )));
        }
        let ty = self.of_same_rows(result, &args);
        let call = WindowCall {
            oid: p.oid,
            name: p.name,
            aggregate: p.kind == b'a',
            args,
            filter,
            ty,
        };
        let same = |b: &Self, other: &WindowCall| {
            let pairs = || other.exprs().zip(call.exprs());
            other.oid == call.oid
                && other.filter.is_some() == call.filter.is_some()
                && pairs().all(|(x, y)| b.same(x, y))
        };
        let own = std::mem::take(&mut self.scope().windows);
        let found = (own.calls.iter()).position(|(w, c)| *w == window && same(self, c));
        self.scope().windows = own;
        let calls = &mut self.scope().windows.calls;
        let index = found.unwrap_or(calls.len());
        if found.is_none() {
            calls.push((window, call));
        }
        Ok(Expr::Window { index, ty })
    }

    /// Fails unless `p`, called `name`, may be called with `OVER`.
    fn check_over(&self, f: &FuncCall, p: &ProcRow, name: &str) -> SqlResult<()> {
        let agg = p.kind == b'a';
        let message = match (p.direct_args().is_some(), f.agg_within_group) {
            _ if !agg && p.kind != b'w' => format!(
                "OVER specified, but {name} is not a window function nor an aggregate function"
            ),
            (true, false) => {
                format!("WITHIN GROUP is required for ordered-set aggregate {name}")
            }
            (true, true) => {
                return Err(self.err_at(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    format!("OVER is not supported for ordered-set aggregate {name}"),
                    f.location,
                ));
            }
            (false, true) if agg => {
                format!("{name} is not an ordered-set aggregate, so it cannot have WITHIN GROUP")
            }
            (false, true) => format!("window function {name} cannot have WITHIN GROUP"),
            (false, false) => return Ok(()),
        };
        Err(self.err_at(SqlState::WRONG_OBJECT_TYPE, message, f.location))
    }

    /// ParseFuncOrColumn's refusals of what else a call says, in its order.
    fn check_form(&self, f: &FuncCall, agg: bool, name: &str) -> SqlResult<()> {
        let refusal = if f.agg_distinct {
            "DISTINCT is not implemented for window functions"
        } else if agg && f.args.is_empty() && !f.agg_star {
            return Err(self.err_at(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{name}(*) must be used to call a parameterless aggregate function"),
                f.location,
            ));
        } else if !f.agg_order.is_empty() {
            "aggregate ORDER BY is not implemented for window functions"
        } else if !agg && f.agg_filter.is_some() {
            "FILTER is not implemented for non-aggregate window functions"
        } else {
            return Ok(());
        };
        Err(self.err_at(SqlState::FEATURE_NOT_SUPPORTED, refusal, f.location))
    }

    /// The arguments as `p` takes them.
    fn window_args(
        &mut self,
        f: &FuncCall,
        p: &ProcRow,
        args: Vec<Expr>,
        inputs: &[u32],
    ) -> SqlResult<Vec<Expr>> {
        let mut out = Vec::with_capacity(args.len());
        for (e, &d) in args.into_iter().zip(&p.args) {
            out.push(match types::is_polymorphic(d) {
                true => {
                    let ty = resolve::resolve_polymorphic(d, inputs, &p.args)?;
                    self.coerce_implicit(e, SqlType::new(ty), f.location)?
                }
                false => self.agg_argument(e, d, f)?,
            });
        }
        Ok(out)
    }

    /// The number of the window that `over` names or describes.
    fn window_of(&mut self, over: &WindowDef) -> SqlResult<usize> {
        let defs = &mut self.scope().windows.named;
        if !over.name.is_empty() {
            let found = defs.iter().position(|d| d.def.name == over.name);
            return found.ok_or_else(|| self.no_window(&over.name, over.location));
        }
        let alike = |d: &Named| {
            d.def.refname == over.refname
                && d.def.frame_options == over.frame_options
                && d.def.partition_clause.len() == over.partition_clause.len()
                && d.def.order_clause.len() == over.order_clause.len()
        };
        let mut text = None;
        for (i, d) in defs.iter_mut().enumerate().filter(|(_, d)| alike(d)) {
            let own = text.get_or_insert_with(|| super::window::unplaced(over));
            let same = d.text();
            if same.text == own.text {
                // They are one only while their literals are equal: see `Binder::same`.
                let places = [&same.places[..], &own.places[..]].concat();
                self.pinned.borrow_mut().extend(places);
                return Ok(i);
            }
        }
        defs.push(Named::new(over.clone(), text));
        Ok(defs.len() - 1)
    }

    pub(super) fn no_window(&self, name: &str, loc: i32) -> SqlError {
        let message = format!("window \"{name}\" does not exist");
        self.err_at(SqlState::UNDEFINED_OBJECT, message, loc)
    }
}
