//! `SELECT` and `INSERT` as executor plans and rows.

use pscale_exec::expr::Expr;
use pscale_exec::plan::{PhysicalPlan, SortKey, TableRef};
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::{Datum, Field, SqlType};

use super::plan::{Op, R, Scope, Stop, input, unsupported};
use super::sql::{Ast, Select, Target};

/// The plan for a `SELECT` over `table` (or no table).
pub fn select(s: &Select, table: Option<&TableRef>, env: Env<'static>) -> R<PhysicalPlan> {
    let alias = s.from.as_ref().and_then(|f| f.1.as_deref());
    let scope = Scope {
        table: table.map(|t| (t, alias)),
        env,
    };
    if super::group::aggregates(s) {
        let input = match table {
            Some(t) => PhysicalPlan::SeqScan {
                table: t.clone(),
                projection: (0..t.columns.len()).collect(),
                filter: s
                    .filter
                    .as_ref()
                    .map(|f| scope.plan_expr(f, Some(SqlType::BOOL)))
                    .transpose()?,
            },
            // One row of no columns for an aggregate over no table,
            // kept or not by the `WHERE`.
            None => {
                let one = PhysicalPlan::Values {
                    schema: vec![],
                    rows: vec![vec![]],
                };
                match &s.filter {
                    None => one,
                    Some(f) => PhysicalPlan::Filter {
                        input: Box::new(one),
                        predicate: scope.plan_expr(f, Some(SqlType::BOOL))?,
                    },
                }
            }
        };
        return super::group::plan(s, input, &scope);
    }
    let mut exprs = Vec::new();
    for t in &s.targets {
        match t {
            Target::Star => {
                let Some(t) = table else {
                    return unsupported("* without a table");
                };
                exprs.extend(
                    (0..t.columns.len()).map(|i| (Expr::col(i), t.columns[i].name.clone())),
                );
            }
            Target::Expr(a) => exprs.push((scope.plan_expr(a, None)?, "?column?".into())),
        }
    }
    let Some(t) = table else {
        if s.filter.is_some() || !s.order.is_empty() || s.limit.is_some() {
            return unsupported("WHERE, ORDER BY or LIMIT without a table");
        }
        let schema = exprs
            .iter()
            .map(|(e, n)| Ok(Field::new(n.clone(), e.ty(&[])?, true)))
            .collect::<R<Vec<_>>>()?;
        return Ok(PhysicalPlan::Values {
            schema,
            rows: vec![exprs.into_iter().map(|x| x.0).collect()],
        });
    };
    let filter = s
        .filter
        .as_ref()
        .map(|f| scope.plan_expr(f, Some(SqlType::BOOL)))
        .transpose()?;
    let mut plan = PhysicalPlan::SeqScan {
        table: t.clone(),
        projection: (0..t.columns.len()).collect(),
        filter,
    };
    if !s.order.is_empty() {
        let mut keys = Vec::new();
        for (a, desc, nulls) in &s.order {
            let expr = match a {
                Ast::Num(n) => {
                    let i: usize = n
                        .parse()
                        .map_err(|_| Stop::Unsupported("ORDER BY constant".into()))?;
                    match s.targets.get(i - 1) {
                        Some(Target::Expr(a)) => scope.plan_expr(a, None)?,
                        _ => return unsupported("ORDER BY a star ordinal"),
                    }
                }
                a => scope.plan_expr(a, None)?,
            };
            keys.push(SortKey {
                expr,
                descending: *desc,
                nulls_first: nulls.unwrap_or(*desc),
            });
        }
        plan = PhysicalPlan::Sort {
            input: Box::new(plan),
            keys,
        };
    }
    plan = PhysicalPlan::Project {
        input: Box::new(plan),
        exprs,
    };
    if let Some(l) = &s.limit {
        let limit = scope.plan_expr(l, Some(SqlType::INT8))?;
        plan = PhysicalPlan::Limit {
            input: Box::new(plan),
            limit: Some(limit),
            offset: None,
        };
    }
    Ok(plan)
}

/// The row an `INSERT` stores: each value assigned to its column's type.
pub fn insert_row(
    table: &TableRef,
    cols: &[usize],
    values: &[Ast],
    env: Env<'static>,
) -> R<Vec<Datum>> {
    if cols.len() != values.len() {
        return unsupported("INSERT column count");
    }
    let scope = Scope { table: None, env };
    let mut row = vec![Datum::Null; table.columns.len()];
    for (&c, v) in cols.iter().zip(values) {
        let ty = table.columns[c].ty;
        let e = match scope.resolve(v)? {
            // A literal into a string column checks its length as
            // `varchar_input` does: an assignment, not `CAST`.
            Op::Unknown(s) if ty.kind.is_string() => {
                Expr::lit(Datum::Text(s.into())).assign_cast(ty)
            }
            Op::Unknown(s) => input(&s, ty, &env)?,
            Op::Typed(e, t) if t == ty => e,
            Op::Typed(
                Expr::Literal {
                    value: Datum::Null, ..
                },
                _,
            ) => Expr::null(ty),
            Op::Typed(e, _) => e.assign_cast(ty),
        };
        row[c] = pscale_exec::scalar::eval::eval_row(&e.fold(&[])?, &[], &env)?;
    }
    Ok(row)
}
