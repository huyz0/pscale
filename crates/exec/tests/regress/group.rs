//! `SELECT` with aggregates, `GROUP BY` or `HAVING`, as Postgres plans it:
//! the scan and its `WHERE`, then a `HashAggregate` on the grouping
//! expressions and every aggregate call, then `HAVING`, `ORDER BY`, the
//! select list and `LIMIT` over its output. The expressions after the
//! aggregate read a grouping expression, matched as written, or an
//! aggregate's result, each rewritten to a column of that output.

use pscale_exec::expr::{AggExpr, AggFunc};
use pscale_exec::plan::{PhysicalPlan, SortKey, TableRef};
use pscale_exec::types::SqlType;

use super::plan::{R, Scope, Stop, unsupported};
use super::sql::{Ast, Select, Target};

/// Whether `s` aggregates.
pub fn aggregates(s: &Select) -> bool {
    fn has(a: &Ast) -> bool {
        let mut found = false;
        walk(a, &mut |x| found |= matches!(x, Ast::Agg(..)));
        found
    }
    !s.group_by.is_empty()
        || s.having.is_some()
        || s.targets
            .iter()
            .any(|t| matches!(t, Target::Expr(a) if has(a)))
}

fn walk(a: &Ast, f: &mut impl FnMut(&Ast)) {
    f(a);
    let mut each = |xs: &[&Ast]| xs.iter().for_each(|x| walk(x, f));
    match a {
        Ast::Cast(x, _) | Ast::Unary(_, x) => each(&[x]),
        Ast::Binary(_, l, r) => each(&[l, r]),
        Ast::Func(_, xs) => each(&xs.iter().collect::<Vec<_>>()),
        Ast::InList(x, xs, _) => {
            each(&[x]);
            each(&xs.iter().collect::<Vec<_>>());
        }
        Ast::Between(x, l, h, _) => each(&[x, l, h]),
        Ast::Case(o, ws, e) => {
            if let Some(o) = o {
                each(&[o]);
            }
            for (w, t) in ws {
                each(&[w, t]);
            }
            if let Some(e) = e {
                each(&[e]);
            }
        }
        // An aggregate's argument is read below the aggregate.
        Ast::Agg(..) | Ast::Num(_) | Ast::Str(_) | Ast::Null | Ast::Bool(_) | Ast::Col(..) => {}
    }
}

/// `a` over the aggregate's output: a grouping expression or an aggregate
/// call becomes its output column (`#g<k>`, `#a<k>`, adding the call to
/// `aggs`); anything else is rewritten part by part.
fn rewrite(a: &Ast, groups: &[Ast], aggs: &mut Vec<Ast>) -> Ast {
    if let Some(k) = groups.iter().position(|g| g == a) {
        return Ast::Col(None, format!("#g{k}"));
    }
    let mut r = |x: &Ast| Box::new(rewrite(x, groups, aggs));
    match a {
        Ast::Agg(..) => {
            let k = match aggs.iter().position(|x| x == a) {
                Some(k) => k,
                None => {
                    aggs.push(a.clone());
                    aggs.len() - 1
                }
            };
            Ast::Col(None, format!("#a{k}"))
        }
        Ast::Cast(x, t) => Ast::Cast(r(x), t.clone()),
        Ast::Unary(o, x) => Ast::Unary(o, r(x)),
        Ast::Binary(o, l, rr) => Ast::Binary(o.clone(), r(l), r(rr)),
        Ast::Func(n, xs) => Ast::Func(n.clone(), xs.iter().map(|x| *r(x)).collect()),
        Ast::InList(x, xs, n) => Ast::InList(r(x), xs.iter().map(|x| *r(x)).collect(), *n),
        Ast::Between(x, l, h, n) => Ast::Between(r(x), r(l), r(h), *n),
        Ast::Case(o, ws, e) => Ast::Case(
            o.as_ref().map(|o| r(o)),
            ws.iter().map(|(w, t)| (*r(w), *r(t))).collect(),
            e.as_ref().map(|e| r(e)),
        ),
        Ast::Num(_) | Ast::Str(_) | Ast::Null | Ast::Bool(_) | Ast::Col(..) => a.clone(),
    }
}

/// The plan for an aggregating `SELECT` over `input`, whose rows `scope`
/// reads.
pub fn plan(s: &Select, input: PhysicalPlan, scope: &Scope<'_>) -> R<PhysicalPlan> {
    let mut aggs = Vec::new();
    let mut targets = Vec::new();
    for t in &s.targets {
        match t {
            Target::Star => return unsupported("* with GROUP BY"),
            Target::Expr(a) => targets.push(rewrite(a, &s.group_by, &mut aggs)),
        }
    }
    let having = s
        .having
        .as_ref()
        .map(|h| rewrite(h, &s.group_by, &mut aggs));
    let mut order = Vec::new();
    for (a, desc, nulls) in &s.order {
        let a = match a {
            Ast::Num(n) => {
                let i: usize = n
                    .parse()
                    .map_err(|_| Stop::Unsupported("ORDER BY constant".into()))?;
                match targets.get(i.wrapping_sub(1)) {
                    Some(t) => t.clone(),
                    None => return unsupported("ORDER BY ordinal"),
                }
            }
            a => rewrite(a, &s.group_by, &mut aggs),
        };
        order.push((a, *desc, *nulls));
    }
    let group_by = s
        .group_by
        .iter()
        .enumerate()
        .map(|(k, g)| match g {
            // An ordinal names a select-list entry, as in ORDER BY.
            Ast::Num(_) => unsupported("GROUP BY ordinal"),
            g => Ok((scope.plan_expr(g, None)?, format!("#g{k}"))),
        })
        .collect::<R<Vec<_>>>()?;
    let mut calls = Vec::new();
    for (k, a) in aggs.iter().enumerate() {
        let Ast::Agg(name, arg, filter) = a else {
            unreachable!("only aggregate calls are collected")
        };
        let arg = arg
            .as_deref()
            .map(|x| scope.plan_expr(x, None))
            .transpose()?;
        let func = match (name.as_str(), &arg) {
            ("count", None) => AggFunc::CountStar,
            ("count", Some(_)) => AggFunc::Count,
            ("sum", _) => AggFunc::Sum,
            ("avg", _) => AggFunc::Avg,
            ("min", _) => AggFunc::Min,
            ("max", _) => AggFunc::Max,
            ("bool_and" | "every", _) => AggFunc::BoolAnd,
            ("bool_or", _) => AggFunc::BoolOr,
            (n, _) => return unsupported(format!("aggregate {n}")),
        };
        let mut call = AggExpr::new(func, arg);
        call.filter = filter
            .as_deref()
            .map(|f| scope.plan_expr(f, Some(SqlType::BOOL)))
            .transpose()?;
        calls.push((call, format!("#a{k}")));
    }
    let mut plan = PhysicalPlan::HashAggregate {
        input: Box::new(input),
        group_by,
        aggs: calls,
    };
    let out = TableRef {
        alias: None,
        id: u64::MAX,
        name: "#agg".into(),
        columns: plan.schema()?,
        primary_key: vec![],
        short: None,
        scan: 0,
        heap: 0,
    };
    let post = Scope {
        table: Some((&out, None)),
        env: scope.env,
    };
    if let Some(h) = &having {
        plan = PhysicalPlan::Filter {
            input: Box::new(plan),
            predicate: post.plan_expr(h, Some(SqlType::BOOL))?,
        };
    }
    if !order.is_empty() {
        let mut keys = Vec::new();
        for (a, desc, nulls) in &order {
            keys.push(SortKey {
                expr: post.plan_expr(a, None)?,
                descending: *desc,
                nulls_first: nulls.unwrap_or(*desc),
            });
        }
        plan = PhysicalPlan::Sort {
            input: Box::new(plan),
            keys,
        };
    }
    let exprs = targets
        .iter()
        .map(|t| Ok((post.plan_expr(t, None)?, "?column?".to_string())))
        .collect::<R<Vec<_>>>()?;
    plan = PhysicalPlan::Project {
        input: Box::new(plan),
        exprs,
    };
    if let Some(l) = &s.limit {
        plan = PhysicalPlan::Limit {
            input: Box::new(plan),
            limit: Some(scope.plan_expr(l, Some(SqlType::INT8))?),
            offset: None,
        };
    }
    Ok(plan)
}
