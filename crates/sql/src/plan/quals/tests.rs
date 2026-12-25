//! What conditions cost, and the order they get.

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
