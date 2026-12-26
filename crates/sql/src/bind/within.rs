//! Aggregates `WITHIN GROUP`: percentiles, `mode` and the ranks of a row that is not there.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node, SortBy};

use super::{Binder, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, Expr, SortKey};
use crate::pgcat::ProcRow;
use crate::resolve::{self, func_signature};
use crate::types::{ANY, SqlType, is_supported};

impl Binder<'_> {
    /// `f`, a call of the aggregate `name` with `WITHIN GROUP`.
    pub(super) fn within_group(&mut self, f: &FuncCall, name: &str) -> SqlResult<Expr> {
        let sets = self.set_calls.len();
        let by: Vec<&SortBy> = (f.agg_order.iter())
            .filter_map(|o| match inner(o) {
                Some(N::SortBy(by)) => Some(&**by),
                _ => None,
            })
            .collect();
        self.scope().in_agg = true;
        let bound = self.within_group_args(f, &by);
        self.scope().in_agg = false;
        // ParseFuncOrColumn resolves the direct and the ordering arguments together.
        let (mut args, filter) = bound?;
        let inputs: Vec<u32> = args.iter().map(|e| e.ty().oid).collect();
        let p = resolve::func(name, &inputs).map_err(|e| self.lookup_error(f, &args, e))?;
        let direct = args.len() - by.len();
        self.check_split(f, p, (direct, by.len()), &inputs)?;
        if p.variadic == ANY {
            self.unify(&mut args, direct, f, &by)?;
        }
        let declared = p.args_of(args.len(), false);
        let result = resolve::resolve_polymorphic(p.result, &inputs, &declared)?;
        if !is_supported(result) {
            return Err(SqlError::unsupported(&format!(
                "aggregate {}",
                func_signature(name, &p.args)
            )));
        }
        let taken = args.into_iter().zip(&*declared);
        let taken = taken.map(|(e, &d)| self.agg_argument(e, d, f));
        let mut direct_args = taken.collect::<SqlResult<Vec<Expr>>>()?;
        let mut order = Vec::with_capacity(by.len());
        for (expr, by) in direct_args.split_off(direct).into_iter().zip(&by) {
            let (descending, nulls_first) = self.sort_order(by, expr.ty())?;
            order.push(SortKey {
                expr,
                descending,
                nulls_first,
            });
        }
        self.no_sets_in(
            sets,
            "aggregate function calls cannot contain set-returning function calls",
        )?;
        let call = AggCall {
            oid: p.oid,
            name: p.name,
            arg: order.first().map(|k| k.expr.clone()),
            second: None,
            distinct: false,
            order,
            filter,
            direct: direct_args,
            ty: SqlType::new(result),
        };
        let e = self.add_agg(call)?;
        if let (Expr::Agg { index, .. }, true) = (&e, direct > 0) {
            self.scope().directs.push((*index, f.args.clone()));
        }
        Ok(e)
    }

    /// The direct arguments and then the keys, and the filter.
    fn within_group_args(
        &mut self,
        f: &FuncCall,
        by: &[&SortBy],
    ) -> SqlResult<(Vec<Expr>, Option<Expr>)> {
        let (mut args, names) = self.call_args(&f.args)?;
        for by in by {
            let empty = Node::default();
            args.push(self.expr(by.node.as_deref().unwrap_or(&empty))?);
        }
        let filter = self.agg_filter(f)?;
        if !names.is_empty() {
            return Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                "positional argument cannot follow named argument",
                by.first()
                    .and_then(|by| by.node.as_deref())
                    .map_or(-1, location),
            ));
        }
        Ok((args, filter))
    }

    /// Fails unless `p` takes this many `direct` arguments with this many `keys`.
    pub(super) fn check_split(
        &self,
        f: &FuncCall,
        p: &ProcRow,
        (direct, keys): (usize, usize),
        inputs: &[u32],
    ) -> SqlResult<()> {
        let name = p.name;
        let hint = match p.direct_args() {
            None => {
                return Err(self.err_at(
                    SqlState::WRONG_OBJECT_TYPE,
                    format!(
                        "{name} is not an ordered-set aggregate, so it cannot have WITHIN GROUP"
                    ),
                    f.location,
                ));
            }
            Some(_) if p.variadic == ANY => {
                if direct == keys {
                    return Ok(());
                }
                format!(
                    "To use the hypothetical-set aggregate {name}, the number of hypothetical direct arguments (here {direct}) must match the number of ordering columns (here {keys})."
                )
            }
            Some(n) if n == direct => return Ok(()),
            Some(n) => {
                let s = if n == 1 { "" } else { "s" };
                format!(
                    "There is an ordered-set aggregate {name}, but it requires {n} direct argument{s}, not {direct}."
                )
            }
        };
        let message = format!("function {} does not exist", func_signature(name, inputs));
        Err(self
            .err_at(SqlState::UNDEFINED_FUNCTION, message, f.location)
            .with_hint(hint))
    }

    /// `unify_hypothetical_args`: each of the `direct` arguments and its key get one type.
    fn unify(
        &mut self,
        args: &mut [Expr],
        direct: usize,
        f: &FuncCall,
        by: &[&SortBy],
    ) -> SqlResult<()> {
        for (i, by) in by.iter().enumerate() {
            let pair = [args[direct + i].clone(), args[i].clone()];
            let at = |n: Option<&Node>| n.map_or(-1, location);
            let places = [at(by.node.as_deref()), at(f.args.get(i))];
            let ty = self.common_type(&pair, &places, "WITHIN GROUP")?;
            let [key, given] = pair;
            args[i] = self.coerce_implicit(given, ty, places[1])?;
            args[direct + i] = self.coerce_implicit(key, ty, places[0])?;
        }
        Ok(())
    }
}
