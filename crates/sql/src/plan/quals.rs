//! Orders each node's conjuncts by evaluation cost, as Postgres's `order_qual_clauses` does:
//! a stable sort by the per-tuple cost `cost_qual_eval` gives each clause, so a cheap test that
//! rejects a row runs before a costly one, and before one that would raise an error on that
//! row. The executor evaluates `AND` arms in plan order, so this order is visible: with
//! `1 / (b - 10) > 0 AND a <> 1` Postgres never divides on the row where `a = 1`.
//!
//! Costs are in units of `cpu_operator_cost`, and an expression that reads no column costs
//! nothing: Postgres has folded it to a constant. Otherwise an operator, function or cast counts 1,
//! an `IN` list or an `ANY` half an operator per element (Postgres's estimate for a
//! `ScalarArrayOpExpr`), or 2 where Postgres hashes the elements, and columns, constants, parameters, `AND`, `OR`, `NOT`, null and boolean tests,
//! `CASE` and `COALESCE` count nothing beyond their arguments. A cast counts 1 whatever its
//! kind; Postgres counts a binary-compatible relabelling 0 and an I/O cast 2, which reorders
//! only conjuncts that differ by nothing else. Postgres does not hash the elements where the two
//! sides are of different types, which are cast to one here.
//!
//! A scan's filter first takes the order of Postgres's `baserestrictinfo`: an equality that
//! reads the scanned row (against a constant, a parameter, an init value or another
//! expression of the row) joins an equivalence class instead of the list, and comes back as a
//! derived clause after the others (`generate_base_implied_equalities`). So
//! `z = 5 AND x > 1000` runs `x > 1000` first even at equal cost.

use pscale_exec::arrays::{ArrayOp, Test};
use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::types::Datum;
use pscale_exec::types::array::ArrayRef;

/// The per-row cost of evaluating `e`, in operator units, doubled so that the half-operator
/// `IN` element stays an integer.
fn cost(e: &X) -> u64 {
    // Postgres folds an expression that reads no column to a constant before costing it (or
    // raises while planning); here it is folded, or computed once as an init value.
    if !reads_columns(e) && !e.is_volatile() {
        return 0;
    }
    let own = match e {
        X::Unary {
            op: UnaryOp::Neg, ..
        }
        | X::Binary { .. }
        | X::Func { .. }
        | X::Cast { .. } => 2,
        X::NullIf { .. } => 2,
        X::InList { list, .. } => {
            let fixed = !list.iter().any(reads_columns);
            elements(list.len() as u64, fixed)
        }
        X::Array {
            op: ArrayOp::Any { test, all },
            args,
            ..
        } => {
            let equal = match all {
                false => Test::Op(BinaryOp::Eq),
                true => Test::Op(BinaryOp::Ne),
            };
            let hashed = *test == equal && is_folded(&args[1]);
            elements(array_len(&args[1]), hashed)
        }
        X::Array {
            op: ArrayOp::Call(_),
            ..
        } => 2,
        X::Extreme { .. } => 1,
        X::Subplan { .. } => SUBPLAN,
        X::Case {
            operand: Some(_),
            whens,
            ..
        } => 2 * whens.len() as u64,
        _ => 0,
    };
    let mut sum = own;
    children(e, &mut |c| sum += cost(c));
    sum
}

/// What a subquery's run for a row is taken to cost: more than whatever is computed of the row alone.
const SUBPLAN: u64 = 10_000;

/// What comparing with each of `n` elements costs, or, from `MIN_ARRAY_SIZE_FOR_HASHED_SAOP`
/// elements on, looking a value up among those that can be `hashed`.
fn elements(n: u64, hashed: bool) -> u64 {
    match hashed && n >= 9 {
        true => 4,
        false => n,
    }
}

/// `estimate_array_length`. Postgres knows the array that a parameter or a literal of a cached
/// plan holds and this plan does not: most are short.
fn array_len(e: &X) -> u64 {
    match e {
        X::Literal {
            value: Datum::Array(b),
            ..
        } => ArrayRef::new(b).map_or(0, |a| a.len() as u64),
        X::Array {
            op: ArrayOp::Build { nested: false },
            args,
            ..
        } => args.len() as u64,
        X::Param { .. } => 1,
        X::Cast { arg, .. } => array_len(arg),
        _ => 10,
    }
}

/// Calls `f` on each direct sub-expression of `e`.
fn children(e: &X, f: &mut impl FnMut(&X)) {
    match e {
        X::Unary { arg, .. } | X::Cast { arg, .. } | X::AssignCast { arg, .. } => f(arg),
        X::Binary { left, right, .. } | X::NullIf { left, right } => {
            f(left);
            f(right);
        }
        X::And(es)
        | X::Or(es)
        | X::Coalesce(es)
        | X::Extreme { args: es, .. }
        | X::Func { args: es, .. }
        | X::Array { args: es, .. } => es.iter().for_each(f),
        X::Subplan { args, .. } => args.iter().for_each(|(a, _)| f(a)),
        X::InList { arg, list, .. } => {
            f(arg);
            list.iter().for_each(f);
        }
        X::Case {
            operand,
            whens,
            otherwise,
        } => {
            operand.iter().for_each(|o| f(o));
            for (w, t) in whens {
                f(w);
                f(t);
            }
            otherwise.iter().for_each(|o| f(o));
        }
        _ => {}
    }
}

/// `e` with its top-level conjuncts in cost order, ties kept in written order.
fn order(e: &mut X) {
    if let X::And(arms) = e {
        arms.sort_by_cached_key(cost);
    }
}

fn order_opt(e: &mut Option<X>) {
    if let Some(e) = e {
        order(e);
    }
}

/// Whether Postgres has the value of `e` when it plans.
fn is_folded(e: &X) -> bool {
    let mut any = false;
    e.visit(&mut |x| any |= matches!(x, X::Column(_) | X::InitRef { .. }));
    !any
}

fn reads_columns(e: &X) -> bool {
    let mut any = false;
    e.visit(&mut |x| any |= matches!(x, X::Column(_)));
    any
}

/// An equality reading the row: its sides join an equivalence class.
fn joins_class(e: &X) -> bool {
    if e.is_volatile() {
        return false;
    }
    matches!(e, X::Binary { op: BinaryOp::Eq, left, right }
        if reads_columns(left) || reads_columns(right))
}

/// A scan filter: equivalence-class equalities after the other conjuncts, then by cost.
fn order_scan(e: &mut Option<X>) {
    if let Some(X::And(arms)) = e {
        let (mut rest, classes): (Vec<X>, Vec<X>) = std::mem::take(arms)
            .into_iter()
            .partition(|a| !joins_class(a));
        rest.extend(classes);
        *arms = rest;
    }
    order_opt(e);
}

/// Orders the conjuncts of every scan filter, filter and join predicate in `p`.
pub(crate) fn order_quals(p: &mut P) {
    match p {
        P::SeqScan { filter, .. }
        | P::IndexScan { filter, .. }
        | P::IndexProbe { filter, .. }
        | P::PkGet { filter, .. } => order_scan(filter),
        P::Keyed { input, .. } => order_quals(input),
        P::Filter { input, predicate } => {
            order(predicate);
            order_quals(input);
        }
        P::HashJoin {
            left,
            right,
            residual: pred,
            ..
        }
        | P::NestedLoopJoin {
            left,
            right,
            predicate: pred,
            ..
        } => {
            order_opt(pred);
            order_quals(left);
            order_quals(right);
        }
        P::Project { input, .. }
        | P::Expand { input, .. }
        | P::Lateral { input, .. }
        | P::HashAggregate { input, .. }
        | P::Window { input, .. }
        | P::Sort { input, .. }
        | P::Limit { input, .. } => order_quals(input),
        P::Append { inputs, .. } => inputs.iter_mut().for_each(order_quals),
        P::Nearest { input, path, .. } => {
            order_quals(input);
            path.iter_mut().for_each(|p| order_quals(p));
        }
        P::Insert { source, .. } => order_quals(source),
        P::Update { source, joined, .. } | P::Delete { source, joined, .. } => {
            order_quals(source);
            super::joined::recheck(joined).map(order_quals);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pscale_exec::expr::Func;
    use pscale_exec::types::{Datum, SqlType, TypeKind};

    #[test]
    fn scan_filters_put_class_equalities_after_the_rest() {
        let eq_const = X::col(2).binary(BinaryOp::Eq, X::lit(Datum::Int4(5)));
        let const_eq = X::lit(Datum::Int4(7)).binary(BinaryOp::Eq, X::col(1));
        let cols_eq = X::col(0).binary(BinaryOp::Eq, X::col(1));
        let gt = X::col(0).binary(BinaryOp::Gt, X::lit(Datum::Int4(1000)));
        let mut f = Some(X::And(vec![
            eq_const.clone(),
            const_eq.clone(),
            cols_eq.clone(),
            gt.clone(),
        ]));
        order_scan(&mut f);
        assert_eq!(
            f,
            Some(X::And(vec![gt.clone(), eq_const, const_eq, cols_eq]))
        );
        // A lone conjunct and no filter stay as they are.
        let mut one = Some(gt.clone());
        order_scan(&mut one);
        assert_eq!(one, Some(gt));
        let mut none = None;
        order_scan(&mut none);
        assert_eq!(none, None);
    }

    #[test]
    fn cheap_conjuncts_run_first_and_ties_keep_their_order() {
        let div = X::lit(Datum::Int4(1))
            .binary(
                BinaryOp::Div,
                X::col(1).binary(BinaryOp::Sub, X::lit(Datum::Int4(10))),
            )
            .binary(BinaryOp::Gt, X::lit(Datum::Int4(0)));
        let ne1 = X::col(0).binary(BinaryOp::Ne, X::lit(Datum::Int4(1)));
        let ne3 = X::col(0).binary(BinaryOp::Ne, X::lit(Datum::Int4(3)));
        let null = X::col(2).unary(UnaryOp::IsNull);
        let mut e = X::And(vec![div.clone(), ne1.clone(), null.clone(), ne3.clone()]);
        order(&mut e);
        assert_eq!(e, X::And(vec![null, ne1, ne3, div]));
    }

    /// It is not folded away, and belongs to no equivalence class.
    #[test]
    fn a_volatile_call_costs_one_and_joins_no_class() {
        let func = Func::named("random", &[TypeKind::Int4; 2]).expect("random");
        let nine = || X::lit(Datum::Int4(9));
        let args = vec![nine(), nine()];
        let random = X::Func { func, args };
        assert_eq!(cost(&random), 2);
        let eq = X::col(0).binary(BinaryOp::Eq, random);
        assert!(!joins_class(&eq));
        assert!(joins_class(&X::col(0).binary(BinaryOp::Eq, nine())));
    }

    #[test]
    fn in_lists_cost_half_an_operator_per_element() {
        let list = |n: i32| X::InList {
            arg: Box::new(X::col(0)),
            list: (0..n).map(|i| X::lit(Datum::Int4(i))).collect(),
            negated: false,
        };
        assert_eq!(cost(&list(2)), 2);
        assert_eq!(cost(&list(5)), 5);
        assert_eq!(cost(&list(8)), 8);
        // Hashed.
        assert_eq!(cost(&list(9)), 4);
        let neg = X::col(0).unary(UnaryOp::Neg);
        assert_eq!(cost(&neg), 2);
        assert_eq!(cost(&X::col(0).unary(UnaryOp::Not)), 0);
    }

    #[test]
    fn an_array_costs_as_many_elements_as_it_has() {
        let ints = TypeKind::Int4.array().expect("an array type");
        let any = |test: &Test, all, array| X::Array {
            op: ArrayOp::Any {
                test: test.clone(),
                all,
            },
            args: vec![X::col(0), array],
            ty: SqlType::of(TypeKind::Bool),
        };
        let build = |n| X::Array {
            op: ArrayOp::Build { nested: false },
            args: vec![X::lit(Datum::Int4(1)); n],
            ty: SqlType::of(ints),
        };
        let fixed = |n| {
            let e = pscale_exec::scalar::eval::eval_row(&build(n), &[], &Default::default());
            X::lit(e.expect("an array"))
        };
        let (eq, ne) = (Test::Op(BinaryOp::Eq), Test::Op(BinaryOp::Ne));
        for (test, all, hashed) in [
            (&eq, false, 4),
            (&ne, true, 4),
            (&ne, false, 20),
            (&eq, true, 20),
        ] {
            assert_eq!(cost(&any(test, all, fixed(20))), hashed);
            assert_eq!(cost(&any(test, all, fixed(8))), 8);
            // Postgres folds it.
            assert_eq!(cost(&any(test, all, build(20))), hashed);
        }
        let param = X::Param {
            index: 0,
            ty: SqlType::of(ints),
        };
        assert_eq!(cost(&any(&eq, false, param.clone())), 1);
        assert_eq!(cost(&any(&eq, false, param.cast(SqlType::of(ints)))), 1);
        assert_eq!(cost(&any(&eq, false, X::col(1))), 10);
        // A subquery's, which is known once the query runs.
        let ty = SqlType::of(ints);
        let subquery = X::InitRef { index: 0, ty };
        assert_eq!(cost(&any(&eq, false, subquery.clone())), 10);
        assert_eq!(cost(&any(&eq, false, subquery.cast(ty))), 10);
    }

    #[test]
    fn case_and_nullif_count_their_comparisons_and_arguments() {
        let c = X::Case {
            operand: Some(Box::new(X::col(0))),
            whens: vec![
                (X::lit(Datum::Int4(1)), X::col(1)),
                (X::lit(Datum::Int4(2)), X::col(1).unary(UnaryOp::Neg)),
            ],
            otherwise: Some(Box::new(X::col(2).cast(pscale_exec::types::SqlType::INT8))),
        };
        // Two comparisons, a negation and a cast.
        assert_eq!(cost(&c), 8);
        let searched = X::Case {
            operand: None,
            whens: vec![(X::col(0).unary(UnaryOp::IsNull), X::col(1))],
            otherwise: None,
        };
        assert_eq!(cost(&searched), 0);
        let n = X::NullIf {
            left: Box::new(X::col(0)),
            right: Box::new(X::col(1).binary(BinaryOp::Add, X::col(2))),
        };
        assert_eq!(cost(&n), 4);
        let co = X::Coalesce(vec![X::col(0), X::col(1).unary(UnaryOp::Neg)]);
        assert_eq!(cost(&co), 2);
    }

    /// Every qual position in `p`: scan filters, filters and join predicates.
    fn quals<'p>(p: &'p P, out: &mut Vec<&'p X>) {
        match p {
            P::SeqScan { filter, .. }
            | P::IndexScan { filter, .. }
            | P::IndexProbe { filter, .. }
            | P::PkGet { filter, .. } => {
                out.extend(filter.iter());
            }
            P::Filter { input, predicate } => {
                out.push(predicate);
                quals(input, out);
            }
            P::HashJoin {
                left,
                right,
                residual: pred,
                ..
            }
            | P::NestedLoopJoin {
                left,
                right,
                predicate: pred,
                ..
            } => {
                out.extend(pred.iter());
                quals(left, out);
                quals(right, out);
            }
            P::Keyed { input, .. }
            | P::Project { input, .. }
            | P::Expand { input, .. }
            | P::Lateral { input, .. }
            | P::HashAggregate { input, .. }
            | P::Window { input, .. }
            | P::Sort { input, .. }
            | P::Nearest { input, .. }
            | P::Limit { input, .. }
            | P::Insert { source: input, .. }
            | P::Update { source: input, .. }
            | P::Delete { source: input, .. } => quals(input, out),
            P::Append { inputs, .. } => inputs.iter().for_each(|i| quals(i, out)),
            _ => {}
        }
    }

    #[test]
    fn every_qual_position_is_ordered() {
        // The costly arm is written first everywhere.
        for sql in [
            "select * from t join u on a = x and b / (x - 10) > 0 and c <> y",
            "select * from t left join u on a = x and b / (x - 10) > 0 and c <> y",
            "select b, count(*) from t group by b having 1 / (count(*) - 10) > 0 and min(a) <> 1",
            "delete from t where 1 / (b - 10) > 0 and c <> 'x'",
            "update t set b = 1 where 1 / (b - 10) > 0 and c <> 'x'",
            "insert into u select a, c from t where 1 / (b - 10) > 0 and c <> 'x'",
        ] {
            for settings in [
                crate::plan::PlanSettings::default(),
                crate::plan::PlanSettings {
                    hashjoin: false,
                    ..crate::plan::PlanSettings::default()
                },
            ] {
                let p = crate::plan::tests::root(sql, settings).expect("plans");
                let mut found = Vec::new();
                quals(&p, &mut found);
                let ands: Vec<&Vec<X>> = found
                    .into_iter()
                    .filter_map(|q| match q {
                        X::And(arms) => Some(arms),
                        _ => None,
                    })
                    .collect();
                assert!(!ands.is_empty(), "{sql}: no conjunction in {p:?}");
                for arms in ands {
                    let costs: Vec<u64> = arms.iter().map(cost).collect();
                    assert!(costs.is_sorted(), "{sql}: {costs:?} in {p:?}");
                    assert!(costs[0] < costs[costs.len() - 1], "{sql}: {costs:?}");
                }
            }
        }
    }

    #[test]
    fn casts_and_in_lists_cost_their_arguments_too() {
        let sum = X::col(0).binary(BinaryOp::Add, X::col(1));
        // The cast and the addition.
        assert_eq!(
            cost(&sum.clone().cast(pscale_exec::types::SqlType::INT8)),
            4
        );
        assert_eq!(cost(&sum.clone().unary(UnaryOp::Neg)), 4);
        let list = X::InList {
            arg: Box::new(sum),
            list: vec![X::lit(Datum::Int4(1)), X::col(2).unary(UnaryOp::Neg)],
            negated: false,
        };
        // Two elements, the addition and the negation.
        assert_eq!(cost(&list), 6);
        let three = X::Case {
            operand: Some(Box::new(X::col(0))),
            whens: (0..3)
                .map(|i| (X::lit(Datum::Int4(i)), X::col(1)))
                .collect(),
            otherwise: None,
        };
        assert_eq!(cost(&three), 6);
    }
}
