//! Tests of subqueries as joins: an `EXISTS`, `IN` or `= ANY` conjunct of a `WHERE` becomes a semi
//! join (its negation an anti join), with the subquery's conjuncts that read the outer query moved
//! into the join's condition.

use crate::ir::{BoolTest, ColId, Expr, JoinKind, Rel, SubqueryKind};
use crate::types::{BOOL, Oid, SqlType};

pub(super) fn conjuncts(e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::And(args) => args.into_iter().for_each(|a| conjuncts(a, out)),
        e => out.push(e),
    }
}

pub(super) fn and(mut v: Vec<Expr>) -> Option<Expr> {
    match v.len() {
        0 => None,
        1 => v.pop(),
        _ => Some(Expr::And(v)),
    }
}

fn reads_any(e: &Expr, ids: &[ColId]) -> bool {
    let mut cols = Vec::new();
    e.columns(&mut cols);
    cols.iter().any(|c| ids.contains(c))
}

/// `rel` with the conjuncts that read `outer` columns taken out of its top filters, which
/// pass through projections; `None` when an outer reference remains anywhere else.
pub(super) fn decorrelate(rel: Rel, outer: &[ColId]) -> Option<(Rel, Vec<Expr>)> {
    match rel {
        Rel::Filter { input, pred } => {
            let (input, mut pulled) = decorrelate(*input, outer)?;
            let mut cs = Vec::new();
            conjuncts(pred, &mut cs);
            let (up, keep): (Vec<Expr>, Vec<Expr>) =
                cs.into_iter().partition(|c| reads_any(c, outer));
            pulled.extend(up);
            let rel = match and(keep) {
                Some(pred) => Rel::Filter {
                    input: Box::new(input),
                    pred,
                },
                None => input,
            };
            Some((rel, pulled))
        }
        Rel::Project { input, mut exprs } => {
            if exprs.iter().any(|(_, e)| reads_any(e, outer)) {
                return None;
            }
            let (input, pulled) = decorrelate(*input, outer)?;
            // The pulled conjuncts read the input's columns: keep those visible above.
            let mut need = Vec::new();
            for p in &pulled {
                p.columns(&mut need);
            }
            for (id, ty) in input.output() {
                if need.contains(&id) && !exprs.iter().any(|(e_id, _)| *e_id == id) {
                    exprs.push((id, Expr::Col { id, ty }));
                }
            }
            Some((
                Rel::Project {
                    input: Box::new(input),
                    exprs,
                },
                pulled,
            ))
        }
        other => {
            let mut free = Vec::new();
            other.free_columns(&mut free);
            (!free.iter().any(|c| outer.contains(c))).then_some((other, Vec::new()))
        }
    }
}

/// Whether `e`, over `r`'s rows, is never null: a non-null constant, or a column that cannot
/// be null in `r`, through casts.
fn non_null(e: &Expr, r: &Rel) -> bool {
    match e {
        Expr::Const { value, .. } => !matches!(value, crate::ir::Value::Null),
        Expr::Col { id, .. } => col_non_null(*id, r),
        Expr::Cast { arg, .. } => non_null(arg, r),
        _ => false,
    }
}

/// Whether column `id` of `r` is never null: a `NOT NULL` table column not on the nullable
/// side of an outer join, or one a filter tests `IS NOT NULL`, or `count`.
fn col_non_null(id: ColId, r: &Rel) -> bool {
    let has = |r: &Rel| r.output().iter().any(|(c, _)| *c == id);
    match r {
        Rel::Scan { table, cols } => cols
            .iter()
            .position(|c| *c == id)
            .is_some_and(|i| table.columns[i].never_null()),
        Rel::Filter { input, pred } => {
            let mut cs = Vec::new();
            conjuncts(pred.clone(), &mut cs);
            cs.iter().any(|c| {
                matches!(c, Expr::IsNull { arg, negated: true }
                    if matches!(**arg, Expr::Col { id: x, .. } if x == id))
            }) || col_non_null(id, input)
        }
        Rel::Sort { input, .. }
        | Rel::First { input, .. }
        | Rel::Limit { input, .. }
        | Rel::LockRows { input, .. }
        | Rel::With { input, .. } => col_non_null(id, input),
        Rel::Project { input, exprs } => exprs
            .iter()
            .find(|(c, _)| *c == id)
            .is_some_and(|(_, e)| non_null(e, input)),
        Rel::Join {
            kind, left, right, ..
        } => {
            if has(left) {
                matches!(
                    kind,
                    JoinKind::Inner | JoinKind::Left | JoinKind::Semi | JoinKind::Anti
                ) && col_non_null(id, left)
            } else {
                *kind == JoinKind::Inner && col_non_null(id, right)
            }
        }
        Rel::Aggregate {
            input,
            groups,
            aggs,
        } => {
            groups
                .iter()
                .find(|(c, _)| *c == id)
                .is_some_and(|(_, e)| non_null(e, input))
                || aggs.iter().any(|(c, a)| *c == id && a.name == "count")
        }
        Rel::Expand { input, .. } | Rel::Lateral { input, .. } => {
            has(input) && col_non_null(id, input)
        }
        // Its columns are the inputs' by place.
        Rel::Append { inputs, cols, .. } => {
            let at = cols.iter().position(|(c, _)| *c == id);
            at.is_some_and(|at| {
                let mut each = inputs.iter();
                each.all(|i| col_non_null(i.output()[at].0, i))
            })
        }
        Rel::Window { input, calls, .. } => match calls.iter().find(|(c, _)| *c == id) {
            Some((_, c)) => c.never_null(),
            None => col_non_null(id, input),
        },
        Rel::Values { .. } | Rel::Common(_) | Rel::Write(..) | Rel::Ranking { .. } => false,
    }
}

/// Whether the row of `args` stands to that of `cols` as `ops` say, all of them; or, if `not`, not so.
pub(super) fn test(args: Vec<Expr>, cols: &[(ColId, SqlType)], ops: &[Oid], not: bool) -> Expr {
    let each = args.into_iter().zip(cols).zip(ops);
    let each = each.map(|((a, &(id, ty)), &oid)| Expr::Op {
        oid,
        args: vec![a, Expr::Col { id, ty }],
        ty: SqlType::new(BOOL),
    });
    let mut each: Vec<Expr> = each.collect();
    let all = match each.len() {
        1 => each.remove(0),
        _ => Expr::And(each),
    };
    match not {
        true => Expr::Not(Box::new(all)),
        false => all,
    }
}

/// The semi or anti join a `WHERE` conjunct stands for, if it is a subquery test that one can do.
fn as_join(c: &Expr, left: &Rel) -> Option<(JoinKind, Rel, Vec<Expr>)> {
    let (negated, sub) = match c {
        Expr::Not(inner) => (true, &**inner),
        e => (false, e),
    };
    let Expr::Subquery { kind, rel, .. } = sub else {
        return None;
    };
    let mut free = Vec::new();
    rel.free_columns(&mut free);
    match kind {
        // Computed once.
        SubqueryKind::Exists if free.is_empty() => return None,
        SubqueryKind::Scalar => return None,
        // Its conditions are asked for each row (`convert_EXISTS_sublink_to_join`).
        SubqueryKind::Exists if rel.draws() => return None,
        // The join would compute it anew for every row it is compared with.
        SubqueryKind::Any { args, .. } if args.iter().any(Expr::is_volatile) => return None,
        _ => {}
    }
    let (right, mut on) = decorrelate((**rel).clone(), &free)?;
    if let SubqueryKind::Any { args, ops, not } = kind {
        let cols = right.output();
        let test = test(args.clone(), &cols, ops, *not);
        let known = args.iter().zip(&cols);
        let known = known.map(|(a, (id, _))| non_null(a, left) && col_non_null(*id, &right));
        // `x NOT IN (s)` in a `WHERE` keeps a row only when no row of `s` makes the test true or
        // null: an anti join on `test IS NOT FALSE`, or on the test itself when neither side can be
        // null (then it can hash).
        on.push(match negated && !known.into_iter().all(|k| k) {
            true => Expr::BoolTest {
                arg: Box::new(test),
                test: BoolTest::IsNotFalse,
            },
            false => test,
        });
    }
    let kind = match negated {
        true => JoinKind::Anti,
        false => JoinKind::Semi,
    };
    Some((kind, right, on))
}

/// Whether `joins` makes a join of `c`, a conjunct over `left`.
pub(super) fn is_join(c: &Expr, left: &Rel) -> bool {
    as_join(c, left).is_some()
}

/// Whether `e` holds a subquery anywhere.
pub(super) fn holds_subquery(e: &Expr) -> bool {
    let mut found = false;
    e.visit(&mut |e| found |= matches!(e, Expr::Subquery { .. } | Expr::Subplan { .. }));
    found
}

/// `rel`, a filter, with those of its conjuncts that are tests of subqueries as joins under it.
pub(super) fn joins(rel: Rel) -> Rel {
    let Rel::Filter { input, pred } = rel else {
        return rel;
    };
    let mut left = *input;
    let (mut all, mut rest) = (Vec::new(), Vec::new());
    conjuncts(pred, &mut all);
    for c in all {
        match as_join(&c, &left) {
            Some((kind, right, mut on)) => {
                if kind == JoinKind::Semi {
                    // What asks nothing of the subquery's rows is asked of the left's alone.
                    let of_right: Vec<ColId> = right.output().iter().map(|(id, _)| *id).collect();
                    let alone = |e: &Expr| !reads_any(e, &of_right) && !e.draws();
                    let (first, kept): (Vec<Expr>, Vec<Expr>) = on.into_iter().partition(alone);
                    on = kept;
                    if let Some(pred) = and(first) {
                        left = joins(Rel::Filter {
                            input: Box::new(left),
                            pred,
                        });
                    }
                }
                left = Rel::Join {
                    kind,
                    left: Box::new(left),
                    right: Box::new(right),
                    on: and(on),
                };
            }
            None => rest.push(c),
        }
    }
    match and(rest) {
        Some(pred) => Rel::Filter {
            input: Box::new(left),
            pred,
        },
        None => left,
    }
}
