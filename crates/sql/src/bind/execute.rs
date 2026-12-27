//! The values that `EXECUTE` gives to a prepared statement's parameters (`EvaluateParams`).

use std::collections::BTreeMap;

use pg_query::protobuf::Node;
use pg_query::protobuf::node::Node as N;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::Datum;

use super::{Binder, Bound, Clause, OutputColumn, Settings, Statement, inner, location};
use crate::catalog::Catalog;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Rel};
use crate::plan::Sizes;
use crate::plan::lower::{Lowerer, from_exec};
use crate::plan::slot::{Slot, slot_to_param};
use crate::resolve::Ctx;
use crate::types::{SqlType, type_name};
use crate::utility::Given as Written;

/// The text before the values, which makes a statement of them.
const BEFORE: &str = "SELECT ";

/// The values of one row.
pub(crate) enum Given {
    /// Literals, read.
    Row(Vec<Datum>),
    /// A query of one row, and its parameters: the literals in it, read.
    Query(Box<Bound>, Vec<Datum>),
}

/// Binds `values`, as many as `types`, each cast to its type as on assignment.
pub(crate) fn values_of(
    catalog: &dyn Catalog,
    settings: &Settings,
    values: &Written,
    types: &[SqlType],
    env: &Env<'_>,
) -> SqlResult<Given> {
    let b = Binder::new(catalog, settings, "");
    if let Ok(given) = given(b, &values.parsed, types, env) {
        return Ok(given);
    }
    // Once more over their text, for where in it the error is.
    let text = format!("{BEFORE}{}", values.text.text);
    let parsed = crate::parse::parse(&text, settings.standard_conforming_strings)?;
    let stmt = parsed.first().and_then(|s| s.stmt.as_deref());
    let Some(N::SelectStmt(select)) = stmt.and_then(inner) else {
        return Err(SqlError::internal("an EXECUTE of no values"));
    };
    let value = |n| match inner(n) {
        Some(N::ResTarget(t)) => t.val.as_deref(),
        _ => None,
    };
    let nodes = select.target_list.iter().filter_map(value);
    let b = Binder::new(catalog, settings, &text);
    given(b, nodes, types, env).map_err(|mut e| {
        if let Some(at) = &mut e.position {
            *at = *at + values.text.before - BEFORE.len() as u32;
        }
        e
    })
}

fn given<'a>(
    mut b: Binder<'_>,
    nodes: impl IntoIterator<Item = &'a Node>,
    types: &[SqlType],
    env: &Env<'_>,
) -> SqlResult<Given> {
    b.no_params = true;
    let mut slots = Vec::new();
    let row = b.values_of(nodes, types, &mut slots);
    let row = match b.pending.take() {
        Some(e) => row.and(Err(e)),
        None => row,
    }?;
    let read = |s: &Slot| s.read(&s.value, env, b.sql, s.loc);
    let literals = slots.iter().map(read).collect::<SqlResult<Vec<_>>>()?;
    let now = Env {
        params: &literals,
        ..*env
    };
    let known = row.iter().map(|e| known(e, &now));
    if let Some(row) = known.collect::<SqlResult<_>>()? {
        return Ok(Given::Row(row));
    }
    let cols: Vec<_> = types.iter().map(|ty| (b.new_col("", ""), *ty)).collect();
    let output = |(id, ty): &(_, SqlType)| OutputColumn {
        name: String::new(),
        ty: *ty,
        id: *id,
    };
    let bound = Bound {
        stmt: Statement::Select {
            output: cols.iter().map(output).collect(),
            rel: Rel::Values {
                rows: vec![row],
                cols,
            },
        },
        params: slots.iter().map(|s| s.ty).collect(),
        next_col: b.next_col,
        sizes: Sizes::default(),
        history: None,
        views: b.views,
    };
    Ok(Given::Query(Box::new(bound), literals))
}

/// The value of `e`, if it takes no more than its parameters and the session's style.
fn known(e: &Expr, env: &Env<'_>) -> SqlResult<Option<Datum>> {
    if let Expr::Param { n, .. } = e {
        return Ok(env.params.get(*n as usize - 1).cloned());
    }
    if !e.is_constant() || e.is_volatile() {
        return Ok(None);
    }
    let e = Lowerer { layout: &[] }.expr(e)?;
    if e.is_stable() {
        return Ok(None);
    }
    Ok(Some(eval_row(&e, &[], env).map_err(from_exec)?))
}

impl Binder<'_> {
    /// The values, their literals made parameters.
    fn values_of<'a>(
        &mut self,
        nodes: impl IntoIterator<Item = &'a Node>,
        types: &[SqlType],
        slots: &mut Vec<Slot>,
    ) -> SqlResult<Vec<Expr>> {
        self.scopes.push(super::Scope::default());
        self.clause = Clause::Execute;
        let (mut row, mut known) = (Vec::with_capacity(types.len()), BTreeMap::new());
        for (node, ty) in nodes.into_iter().zip(types) {
            let at = location(node);
            let e = self.expr(node)?;
            let given = e.ty();
            let Some(mut e) = self.coerce(e, *ty, Ctx::Assignment, at)? else {
                let e = format!(
                    "parameter ${} of type {} cannot be coerced to the expected type {}",
                    row.len() + 1,
                    type_name(given.oid),
                    type_name(ty.oid)
                );
                let e = self.err_at(SqlState::DATATYPE_MISMATCH, e, at);
                return Err(e.with_hint("You will need to rewrite or cast the expression."));
            };
            slot_to_param(&mut e, 0, slots, &mut known);
            row.push(e);
        }
        self.scopes.pop();
        Ok(row)
    }
}
