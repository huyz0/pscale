//! The oracle's queries (AC-64): scans, filters, projections and
//! aggregates over `t` from `corpus.rs`; `grouped.rs` has the rest.

use pscale_exec::expr::AggFunc::{Avg, BoolAnd, BoolOr, Count, CountStar, Max, Min, Sum};
use pscale_exec::expr::BinaryOp::*;
use pscale_exec::expr::Expr;
use pscale_exec::types::SqlType;

use super::corpus::*;

pub(super) fn q(
    name: &'static str,
    plan: Box<pscale_exec::plan::PhysicalPlan>,
    ordered: bool,
) -> Query {
    Query {
        name,
        plan: *plan,
        ordered,
    }
}

/// Sorted by `id` last, so every order is total.
pub(super) fn by(
    input: Box<pscale_exec::plan::PhysicalPlan>,
    mut keys: Vec<pscale_exec::plan::SortKey>,
    id: usize,
) -> Box<pscale_exec::plan::PhysicalPlan> {
    keys.push(key(c(id), false, false));
    sort(input, keys)
}

pub fn queries() -> Vec<Query> {
    vec![
        // Scans, filters and projections.
        q("scan_all", all_t(), false),
        q("scan_some_columns", scan(false, &[S, ID, F], None), false),
        q(
            "filter_int_gt",
            scan(false, &[ID, K], Some(op(c(K), Gt, i4(1)))),
            false,
        ),
        q(
            "filter_null_test",
            scan(false, &[ID], Some(is_null(c(K)))),
            false,
        ),
        q(
            "filter_float_eq_zero",
            scan(false, &[ID, F], Some(op(c(F), Eq, f8(0.0)))),
            false,
        ),
        q(
            "filter_float_nan",
            scan(false, &[ID], Some(op(c(F), Eq, f8(f64::NAN)))),
            false,
        ),
        q(
            "filter_float_gt_inf",
            scan(false, &[ID], Some(op(c(F), Ge, f8(f64::INFINITY)))),
            false,
        ),
        q(
            "filter_text_like",
            scan(false, &[ID, S], Some(op(c(S), Like, txt("a%")))),
            false,
        ),
        q(
            "filter_text_ilike",
            scan(false, &[ID, S], Some(op(c(S), ILike, txt("A%")))),
            false,
        ),
        q(
            "filter_text_lt_c",
            scan(false, &[ID, S], Some(op(c(S), Lt, txt("a")))),
            false,
        ),
        q(
            "filter_and_or",
            scan(
                false,
                &[ID],
                Some(Expr::Or(vec![
                    Expr::And(vec![op(c(K), Eq, i4(1)), c(FLAG)]),
                    is_null(c(S)),
                ])),
            ),
            false,
        ),
        q(
            "filter_bool_column",
            scan(false, &[ID], Some(c(FLAG))),
            false,
        ),
        q(
            "filter_numeric",
            scan(false, &[ID, N], Some(op(c(N), Gt, op(c(N), Mul, c(N))))),
            false,
        ),
        q(
            "filter_in_list",
            scan(
                false,
                &[ID],
                Some(Expr::InList {
                    arg: Box::new(c(K)),
                    list: vec![i4(1), i4(3), Expr::null(SqlType::INT4)],
                    negated: false,
                }),
            ),
            false,
        ),
        q(
            "filter_not_in_list",
            scan(
                false,
                &[ID],
                Some(Expr::InList {
                    arg: Box::new(c(K)),
                    list: vec![i4(1), i4(3)],
                    negated: true,
                }),
            ),
            false,
        ),
        q(
            "filter_is_distinct",
            scan(false, &[ID], Some(op(c(K), IsDistinctFrom, i4(1)))),
            false,
        ),
        q(
            "filter_operator_node",
            filter(all_t(), op(c(B), Lt, i8(0))),
            false,
        ),
        q(
            "project_arith",
            project(
                all_t(),
                vec![
                    op(c(K), Add, i4(1)),
                    op(c(B), Mul, i8(2)),
                    op(c(F), Div, f8(2.0)),
                ],
            ),
            false,
        ),
        q(
            "project_numeric",
            project(
                all_t(),
                vec![
                    op(c(N), Add, c(N)),
                    op(c(N), Mul, c(N)),
                    op(c(N), Sub, c(N)),
                ],
            ),
            false,
        ),
        q(
            "project_concat_upper",
            project(
                all_t(),
                vec![
                    op(c(S), Concat, txt("!")),
                    Expr::Func {
                        func: pscale_exec::expr::Func::by_oid(871).unwrap(),
                        args: vec![c(S)],
                    },
                ],
            ),
            false,
        ),
        q(
            "project_case",
            project(
                all_t(),
                vec![Expr::Case {
                    operand: None,
                    whens: vec![
                        (op(c(K), Gt, i4(2)), txt("big")),
                        (is_null(c(K)), txt("none")),
                    ],
                    otherwise: Some(Box::new(txt("small"))),
                }],
            ),
            false,
        ),
        q(
            "project_coalesce_nullif",
            project(
                all_t(),
                vec![
                    Expr::Coalesce(vec![c(K), i4(-1)]),
                    Expr::NullIf {
                        left: Box::new(c(K)),
                        right: Box::new(i4(1)),
                    },
                ],
            ),
            false,
        ),
        q(
            "project_casts",
            project(
                all_t(),
                vec![
                    c(K).cast(SqlType::INT8),
                    c(B).cast(SqlType::FLOAT8),
                    c(N).cast(SqlType::FLOAT8),
                    c(ID).cast(SqlType::TEXT),
                ],
            ),
            false,
        ),
        q(
            "project_division_by_zero",
            project(
                all_t(),
                vec![op(c(B), Div, op(c(K), Sub, i4(1)).cast(SqlType::INT8))],
            ),
            false,
        ),
        q(
            "project_int4_overflow",
            project(all_t(), vec![op(c(K), Mul, i4(2_000_000_000))]),
            false,
        ),
        q(
            "project_bigint_overflow",
            project(all_t(), vec![op(c(B), Add, c(B))]),
            false,
        ),
        q(
            "project_float_specials",
            project(all_t(), vec![op(c(F), Mul, f8(-1.0)), op(c(F), Sub, c(F))]),
            false,
        ),
        // Aggregates over the whole table.
        q(
            "count_star",
            group(all_t(), vec![], vec![a(CountStar, None)]),
            false,
        ),
        q(
            "count_column",
            group(
                all_t(),
                vec![],
                vec![
                    a(Count, Some(c(K))),
                    a(Count, Some(c(S))),
                    a(Count, Some(c(F))),
                ],
            ),
            false,
        ),
        q(
            "sum_each_type",
            group(
                all_t(),
                vec![],
                vec![
                    a(Sum, Some(c(K))),
                    a(Sum, Some(c(B))),
                    a(Sum, Some(c(F))),
                    a(Sum, Some(c(N))),
                ],
            ),
            false,
        ),
        q(
            "avg_each_type",
            group(
                all_t(),
                vec![],
                vec![a(Avg, Some(c(K))), a(Avg, Some(c(B))), a(Avg, Some(c(N)))],
            ),
            false,
        ),
        q(
            "avg_float_nan",
            group(all_t(), vec![], vec![a(Avg, Some(c(F)))]),
            false,
        ),
        q(
            "min_max_each_type",
            group(
                all_t(),
                vec![],
                vec![
                    a(Min, Some(c(K))),
                    a(Max, Some(c(B))),
                    a(Min, Some(c(F))),
                    a(Max, Some(c(F))),
                    a(Min, Some(c(N))),
                    a(Max, Some(c(S))),
                    a(Min, Some(c(S))),
                ],
            ),
            false,
        ),
        q(
            "bool_aggs",
            group(
                all_t(),
                vec![],
                vec![a(BoolAnd, Some(c(FLAG))), a(BoolOr, Some(c(FLAG)))],
            ),
            false,
        ),
        q(
            "aggs_over_nothing",
            group(
                scan(false, &[0, 1, 2, 3, 4, 5, 6], Some(op(c(ID), Lt, i4(0)))),
                vec![],
                vec![
                    a(CountStar, None),
                    a(Sum, Some(c(K))),
                    a(Avg, Some(c(F))),
                    a(Max, Some(c(S))),
                    a(BoolAnd, Some(c(FLAG))),
                ],
            ),
            false,
        ),
        q(
            "count_distinct",
            group(
                all_t(),
                vec![],
                vec![
                    distinct(a(Count, Some(c(K)))),
                    distinct(a(Count, Some(c(S)))),
                    distinct(a(Count, Some(c(F)))),
                ],
            ),
            false,
        ),
        q(
            "sum_avg_distinct",
            group(
                all_t(),
                vec![],
                vec![
                    distinct(a(Sum, Some(c(K)))),
                    distinct(a(Avg, Some(c(B)))),
                    distinct(a(Sum, Some(c(N)))),
                ],
            ),
            false,
        ),
        q(
            "aggregate_filter",
            group(
                all_t(),
                vec![],
                vec![
                    filtered(a(CountStar, None), op(c(K), Gt, i4(1))),
                    filtered(a(Sum, Some(c(B))), c(FLAG)),
                    filtered(a(Max, Some(c(S))), is_null(c(K))),
                ],
            ),
            false,
        ),
        q(
            "aggregate_of_expression",
            group(
                all_t(),
                vec![],
                vec![
                    a(Sum, Some(op(c(K), Mul, c(K)))),
                    a(Max, Some(op(c(S), Concat, txt("z")))),
                ],
            ),
            false,
        ),
        q(
            "sum_overflow_free_bigint",
            group(
                scan(false, &[B], Some(op(c(B), Gt, i8(1_000_000_000_000)))),
                vec![],
                vec![a(Sum, Some(c(0))), a(Avg, Some(c(0)))],
            ),
            false,
        ),
    ]
}
