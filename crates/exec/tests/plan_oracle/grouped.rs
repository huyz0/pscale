//! The oracle's queries (AC-64) that group, order, limit or join `t` and
//! `u` from `corpus.rs`.

use pscale_exec::expr::AggFunc::{Avg, BoolOr, Count, CountStar, Max, Min, Sum};
use pscale_exec::expr::BinaryOp::*;
use pscale_exec::plan::JoinKind::{Anti, Inner, Left, Semi};

use super::corpus::*;
use super::queries::{by, q};

pub fn queries() -> Vec<Query> {
    let u = || scan(true, &[0, 1], None);
    vec![
        // Grouping.
        q(
            "group_nullable_int",
            group(
                all_t(),
                vec![c(K)],
                vec![a(CountStar, None), a(Sum, Some(c(B)))],
            ),
            false,
        ),
        q(
            "group_text",
            group(
                all_t(),
                vec![c(S)],
                vec![a(CountStar, None), a(Min, Some(c(ID)))],
            ),
            false,
        ),
        q(
            "group_bool",
            group(
                all_t(),
                vec![c(FLAG)],
                vec![a(Count, Some(c(K))), a(Avg, Some(c(N)))],
            ),
            false,
        ),
        q(
            "group_float_zeros_nan",
            group(all_t(), vec![c(F)], vec![a(CountStar, None)]),
            false,
        ),
        q(
            "group_numeric",
            group(all_t(), vec![c(N)], vec![a(CountStar, None)]),
            false,
        ),
        q(
            "group_two_keys",
            group(
                all_t(),
                vec![c(K), c(FLAG)],
                vec![a(CountStar, None), a(Max, Some(c(S)))],
            ),
            false,
        ),
        q(
            "group_expression",
            group(
                all_t(),
                vec![op(c(ID), Mod, i4(3))],
                vec![a(Sum, Some(c(K))), distinct(a(Count, Some(c(S))))],
            ),
            false,
        ),
        q(
            "group_no_aggregates",
            group(all_t(), vec![c(K)], vec![]),
            false,
        ),
        q(
            "group_filter_having",
            filter(
                group(all_t(), vec![c(K)], vec![a(CountStar, None)]),
                op(c(1), Gt, i8(3)),
            ),
            false,
        ),
        q(
            "group_after_filter",
            group(
                scan(false, &[0, 1, 2, 3, 4, 5, 6], Some(op(c(B), Gt, i8(0)))),
                vec![c(S)],
                vec![a(Sum, Some(c(B))), a(BoolOr, Some(c(FLAG)))],
            ),
            false,
        ),
        q(
            "group_filter_clause",
            group(
                all_t(),
                vec![c(K)],
                vec![
                    filtered(a(CountStar, None), c(FLAG)),
                    filtered(a(Avg, Some(c(F))), op(c(F), Gt, f8(0.0))),
                ],
            ),
            false,
        ),
        q(
            "group_sorted",
            by(
                group(all_t(), vec![c(K)], vec![a(CountStar, None)]),
                vec![key(c(1), true, false)],
                0,
            ),
            true,
        ),
        // Sorts.
        q(
            "sort_int_asc",
            by(all_t(), vec![key(c(K), false, false)], ID),
            true,
        ),
        q(
            "sort_int_desc",
            by(all_t(), vec![key(c(K), true, true)], ID),
            true,
        ),
        q(
            "sort_nulls_first_asc",
            by(all_t(), vec![key(c(K), false, true)], ID),
            true,
        ),
        q(
            "sort_nulls_last_desc",
            by(all_t(), vec![key(c(K), true, false)], ID),
            true,
        ),
        q(
            "sort_float_specials",
            by(all_t(), vec![key(c(F), false, false)], ID),
            true,
        ),
        q(
            "sort_float_desc",
            by(all_t(), vec![key(c(F), true, true)], ID),
            true,
        ),
        q(
            "sort_numeric",
            by(all_t(), vec![key(c(N), false, false)], ID),
            true,
        ),
        q(
            "sort_text_c",
            by(all_t(), vec![key(c(S), false, false)], ID),
            true,
        ),
        q(
            "sort_text_desc",
            by(all_t(), vec![key(c(S), true, false)], ID),
            true,
        ),
        q(
            "sort_bool",
            by(all_t(), vec![key(c(FLAG), false, true)], ID),
            true,
        ),
        q(
            "sort_multi_key",
            by(
                all_t(),
                vec![
                    key(c(FLAG), true, false),
                    key(c(S), false, true),
                    key(c(B), true, true),
                ],
                ID,
            ),
            true,
        ),
        q(
            "sort_expression",
            by(all_t(), vec![key(op(c(ID), Mod, i4(4)), false, false)], ID),
            true,
        ),
        q(
            "sort_projected",
            by(
                scan(false, &[S, ID], None),
                vec![key(c(0), false, false)],
                1,
            ),
            true,
        ),
        // Limit and offset.
        q("limit", limit(by(all_t(), vec![], ID), Some(5), None), true),
        q(
            "offset",
            limit(by(all_t(), vec![], ID), None, Some(25)),
            true,
        ),
        q(
            "limit_offset",
            limit(
                by(all_t(), vec![key(c(S), true, true)], ID),
                Some(4),
                Some(3),
            ),
            true,
        ),
        q(
            "limit_zero",
            limit(by(all_t(), vec![], ID), Some(0), None),
            true,
        ),
        q(
            "offset_past_end",
            limit(by(all_t(), vec![], ID), Some(3), Some(100)),
            true,
        ),
        q(
            "top_n_float",
            limit(by(all_t(), vec![key(c(F), true, false)], ID), Some(6), None),
            true,
        ),
        q(
            "limit_after_group",
            limit(
                by(
                    group(all_t(), vec![c(S)], vec![a(CountStar, None)]),
                    vec![],
                    0,
                ),
                Some(3),
                Some(1),
            ),
            true,
        ),
        // Joins, with null keys on both sides.
        q(
            "inner_hash",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Inner,
                vec![(c(1), c(0))],
                None,
            ),
            false,
        ),
        q(
            "left_hash",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Left,
                vec![(c(1), c(0))],
                None,
            ),
            false,
        ),
        q(
            "semi_hash",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Semi,
                vec![(c(1), c(0))],
                None,
            ),
            false,
        ),
        q(
            "anti_hash",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Anti,
                vec![(c(1), c(0))],
                None,
            ),
            false,
        ),
        q(
            "inner_residual",
            hash_join(
                scan(false, &[ID, K, S], None),
                u(),
                Inner,
                vec![(c(1), c(0))],
                Some(op(c(2), Lt, c(4))),
            ),
            false,
        ),
        q(
            "left_residual",
            hash_join(
                scan(false, &[ID, K, S], None),
                u(),
                Left,
                vec![(c(1), c(0))],
                Some(op(c(4), Ne, txt("x"))),
            ),
            false,
        ),
        q(
            "semi_residual",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Semi,
                vec![(c(1), c(0))],
                Some(op(c(3), Like, txt("%q%"))),
            ),
            false,
        ),
        q(
            "anti_residual",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Anti,
                vec![(c(1), c(0))],
                Some(is_null(c(3))),
            ),
            false,
        ),
        q(
            "join_expression_key",
            hash_join(
                scan(false, &[ID, K], None),
                u(),
                Inner,
                vec![(op(c(1), Add, i4(1)), c(0))],
                None,
            ),
            false,
        ),
        q(
            "join_two_keys",
            hash_join(
                scan(false, &[ID, K, S], None),
                scan(false, &[K, S, B], None),
                Inner,
                vec![(c(1), c(0)), (c(2), c(1))],
                None,
            ),
            false,
        ),
        q(
            "nested_loop_inequality",
            nl_join(
                scan(false, &[ID, K], Some(op(c(ID), Lt, i4(8)))),
                u(),
                Inner,
                Some(op(c(1), Lt, c(2))),
            ),
            false,
        ),
        q(
            "nested_loop_left",
            nl_join(
                scan(false, &[ID, K], Some(op(c(ID), Lt, i4(8)))),
                u(),
                Left,
                Some(op(c(1), Gt, c(2))),
            ),
            false,
        ),
        q(
            "nested_loop_semi",
            nl_join(
                scan(false, &[ID, K], None),
                u(),
                Semi,
                Some(op(c(1), Gt, c(2))),
            ),
            false,
        ),
        q(
            "nested_loop_anti",
            nl_join(
                scan(false, &[ID, K], None),
                u(),
                Anti,
                Some(op(c(1), Gt, c(2))),
            ),
            false,
        ),
        q(
            "cross_join",
            nl_join(
                scan(false, &[ID], Some(op(c(ID), Lt, i4(3)))),
                u(),
                Inner,
                None,
            ),
            false,
        ),
        q(
            "join_then_group",
            group(
                hash_join(
                    scan(false, &[ID, K], None),
                    u(),
                    Left,
                    vec![(c(1), c(0))],
                    None,
                ),
                vec![c(3)],
                vec![a(CountStar, None), a(Count, Some(c(0)))],
            ),
            false,
        ),
        q(
            "join_then_sort_limit",
            limit(
                sort(
                    hash_join(
                        scan(false, &[ID, K], None),
                        u(),
                        Inner,
                        vec![(c(1), c(0))],
                        None,
                    ),
                    vec![key(c(3), false, true), key(c(0), true, false)],
                ),
                Some(5),
                None,
            ),
            true,
        ),
        q(
            "self_join_float",
            hash_join(
                scan(false, &[ID, F], None),
                scan(false, &[ID, F], None),
                Inner,
                vec![(c(1), c(1))],
                None,
            ),
            false,
        ),
        q(
            "join_text_key",
            hash_join(
                scan(false, &[ID, S], None),
                scan(false, &[S, ID], None),
                Semi,
                vec![(c(1), c(0))],
                Some(op(c(0), Ne, c(3))),
            ),
            false,
        ),
    ]
}
