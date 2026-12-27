//! The operator suite's table, shared by `benches/ops.rs`, the allocation
//! test and `scripts/exec-vs-pg.sh` (which builds the same shape on
//! Postgres): `t(id int8, k int4, g int4, v float8, s text)`, `k` in
//! 0..1,000, `g` 1,000 groups, `v` in [0, 1), about 10% nulls in `k`, `v`
//! and `s`.

use super::source::MemSource;
use crate::arrays::{ArrayFunc, ArrayOp};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr, Ordered, Regr};
use crate::plan::{JoinKind, PhysicalPlan, SetCall, SortKey, TableRef};
use crate::scalar::eval::Env;
use crate::scalar::ops::parse;
use crate::sets::SetFunc;
use crate::types::{Datum, Field, SqlType, TypeKind};

/// The suite's table definition.
pub fn table() -> TableRef {
    TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("id", SqlType::INT8, false),
            Field::new("k", SqlType::INT4, true),
            Field::new("g", SqlType::INT4, false),
            Field::new("v", SqlType::FLOAT8, true),
            Field::new("s", SqlType::TEXT, true),
        ],
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
    }
}

/// `rows` rows of the suite's table, the same for the same count.
pub fn source(t: &TableRef, rows: usize) -> MemSource {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut all = Vec::with_capacity(rows);
    for i in 0..rows {
        let r = next();
        let null = |bit: u32| (r >> bit).is_multiple_of(10);
        all.push(vec![
            Datum::Int8(i as i64),
            if null(40) {
                Datum::Null
            } else {
                Datum::Int4((r % 1_000) as i32)
            },
            Datum::Int4(((r >> 10) % 1_000) as i32),
            if null(44) {
                Datum::Null
            } else {
                Datum::Float8((r >> 11) as f64 / (1u64 << 53) as f64)
            },
            if null(48) {
                Datum::Null
            } else {
                Datum::Text(format!("s{:05}", (r >> 20) % 100_000).into())
            },
        ]);
    }
    let mut src = MemSource::new();
    src.insert(t, &all).expect("suite rows fit the table");
    src
}

/// The suite's queries over [`table`], by bench name; the comment above
/// each is its SQL, which `scripts/exec-vs-pg.sh` runs on Postgres.
pub fn queries(t: &TableRef) -> Vec<(&'static str, PhysicalPlan)> {
    let scan = |projection: Vec<usize>, filter: Option<Expr>| {
        Box::new(PhysicalPlan::SeqScan {
            table: t.clone(),
            projection,
            filter,
        })
    };
    let json = |name| AggFunc::named(name).expect("there is one");
    // One aggregate of column 1 by column 0, in the order of column `by`.
    let gathered = |columns: Vec<usize>, func: AggFunc, by: Option<usize>| {
        let mut a = AggExpr::new(func, Some(Expr::Column(1)));
        if func == AggFunc::StringAgg {
            a.second = Some(Expr::lit(Datum::Text(",".into())));
        }
        if matches!(func, AggFunc::Json(j) if j.object) {
            a.second = Some(Expr::Column(2));
        }
        a.order = by
            .map(|c| SortKey::asc(Expr::Column(c)))
            .into_iter()
            .collect();
        PhysicalPlan::HashAggregate {
            input: scan(columns, None),
            group_by: vec![(Expr::Column(0), "g".into())],
            aggs: vec![(a, "all".into())],
        }
    };
    // One aggregate over column 1 in order, by column 0.
    let within = |columns: Vec<usize>, func: Ordered, direct: Vec<Expr>| {
        let order = vec![SortKey::asc(Expr::Column(1))];
        PhysicalPlan::HashAggregate {
            input: scan(columns, None),
            group_by: vec![(Expr::Column(0), "g".into())],
            aggs: vec![(AggExpr::ordered(func, direct, order), "found".into())],
        }
    };
    let half = || vec![Expr::lit(Datum::Float8(0.5))];
    // The count and the sum of the rows one function gives, beside its input.
    let summed = |input: Box<PhysicalPlan>, func: SetFunc, args: Vec<Expr>| {
        // Documents are only counted.
        let (ty, agg) = match func {
            SetFunc::PathQuery { .. } => (SqlType::JSONB, AggFunc::Count),
            SetFunc::Members(_) => (SqlType::TEXT, AggFunc::Count),
            _ => (SqlType::INT4, AggFunc::Sum),
        };
        PhysicalPlan::HashAggregate {
            input: Box::new(PhysicalPlan::Expand {
                input,
                carry: vec![],
                sets: vec![SetCall {
                    func,
                    args,
                    cols: match func.columns() {
                        [] if matches!(func, SetFunc::Records(_)) => ["k", "g"]
                            .map(|n| Field::new(n, SqlType::INT4, true))
                            .into(),
                        [] => vec![Field::new("x", ty, true)],
                        own => own.iter().map(|(n, t)| Field::new(*n, *t, true)).collect(),
                    },
                }],
                ordinality: None,
                outer: false,
                on: None,
            }),
            group_by: vec![],
            aggs: vec![
                (AggExpr::new(AggFunc::CountStar, None), "count".into()),
                (AggExpr::new(agg, Some(Expr::Column(0))), "sum".into()),
            ],
        }
    };
    let text = |s: &str| Expr::lit(Datum::Text(s.into()));
    // An object of k and g, by the function `oid`; and their names.
    let object = |oid, ty| Expr::Array {
        op: ArrayOp::Call(ArrayFunc::by_oid(oid).expect("it builds an object")),
        args: vec![text("k"), Expr::Column(0), text("g"), Expr::Column(1)],
        ty,
    };
    let names = || Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: vec![text("k"), text("g")],
        ty: SqlType::of(TypeKind::Text.array().expect("text[]")),
    };
    let by_v = vec![SortKey::asc(Expr::Column(1)), SortKey::asc(Expr::Column(0))];
    // An anti join on g with a residual over v, the left side's ids below
    // `ids`: columns (a.g, a.v, b.g, b.v).
    let anti = |ids: i64, residual: Expr| PhysicalPlan::HashAggregate {
        input: Box::new(PhysicalPlan::HashJoin {
            left: scan(
                vec![2, 3],
                Some(Expr::Column(0).binary(BinaryOp::Lt, Expr::lit(Datum::Int8(ids)))),
            ),
            right: scan(vec![2, 3], None),
            kind: JoinKind::Anti,
            keys: vec![(Expr::Column(0), Expr::Column(0))],
            residual: Some(residual),
        }),
        group_by: vec![],
        aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "count".into())],
    };
    vec![
        // SELECT id, v * 2 FROM t WHERE k < 500
        (
            "scan_filter_project",
            PhysicalPlan::Project {
                input: scan(
                    vec![0, 3],
                    Some(Expr::Column(1).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(500)))),
                ),
                exprs: vec![
                    (Expr::Column(0), "id".into()),
                    (
                        Expr::Column(1).binary(BinaryOp::Mul, Expr::lit(Datum::Float8(2.0))),
                        "v2".into(),
                    ),
                ],
            },
        ),
        // SELECT id, v FROM t ORDER BY v, id
        (
            "sort_1m",
            PhysicalPlan::Sort {
                input: scan(vec![0, 3], None),
                keys: by_v.clone(),
            },
        ),
        // SELECT id, v FROM t ORDER BY v, id LIMIT 100
        (
            "top_100",
            PhysicalPlan::Limit {
                input: Box::new(PhysicalPlan::Sort {
                    input: scan(vec![0, 3], None),
                    keys: by_v,
                }),
                limit: Some(Expr::lit(Datum::Int8(100))),
                offset: None,
            },
        ),
        // SELECT g, count(*), sum(k), avg(v) FROM t GROUP BY g
        (
            "group_by_1k",
            PhysicalPlan::HashAggregate {
                input: scan(vec![1, 2, 3], None),
                group_by: vec![(Expr::Column(1), "g".into())],
                aggs: vec![
                    (AggExpr::new(AggFunc::CountStar, None), "count".into()),
                    (
                        AggExpr::new(AggFunc::Sum, Some(Expr::Column(0))),
                        "sum".into(),
                    ),
                    (
                        AggExpr::new(AggFunc::Avg, Some(Expr::Column(2))),
                        "avg".into(),
                    ),
                ],
            },
        ),
        // SELECT s, count(*) FROM t GROUP BY s
        (
            "group_by_100k",
            PhysicalPlan::HashAggregate {
                input: scan(vec![4], None),
                group_by: vec![(Expr::Column(0), "s".into())],
                aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "count".into())],
            },
        ),
        // SELECT DISTINCT g FROM t
        (
            "distinct",
            PhysicalPlan::HashAggregate {
                input: scan(vec![2], None),
                group_by: vec![(Expr::Column(0), "g".into())],
                aggs: vec![],
            },
        ),
        // SELECT count(*), sum(g) FROM generate_series(1, 1000000) g
        ("series_1m", {
            let ends = [1, 1_000_000].map(|v| Expr::lit(Datum::Int4(v)));
            let row = PhysicalPlan::Values {
                schema: vec![],
                rows: vec![vec![]],
            };
            summed(Box::new(row), SetFunc::Series(TypeKind::Int4), ends.into())
        }),
        // SELECT count(*), sum(x) FROM t, unnest(ARRAY[k, g]) x
        ("unnest", {
            let array = Expr::Array {
                op: ArrayOp::Build { nested: false },
                args: vec![Expr::Column(0), Expr::Column(1)],
                ty: SqlType::of(TypeKind::Int4.array().expect("it has one")),
            };
            summed(scan(vec![1, 2], None), SetFunc::Unnest, vec![array])
        }),
        // SELECT count(*), count(x) FROM t,
        //   jsonb_path_query(jsonb_build_array(k, g), '$[*] ? (@ < 500)') x
        ("path_query", {
            let array = Expr::Array {
                op: ArrayOp::Call(ArrayFunc::by_oid(3271).expect("jsonb_build_array")),
                args: vec![Expr::Column(0), Expr::Column(1)],
                ty: SqlType::JSONB,
            };
            let literal = |text: &str, ty| Expr::Literal {
                value: parse(text, ty, &Env::default()).expect("it is one"),
                ty,
            };
            let args = vec![
                array,
                literal("$[*] ? (@ < 500)", SqlType::JSONPATH),
                literal("{}", SqlType::JSONB),
                Expr::lit(Datum::Bool(false)),
            ];
            summed(
                scan(vec![1, 2], None),
                SetFunc::PathQuery { zoned: false },
                args,
            )
        }),
        // SELECT count(*), count(x) FROM t, json_each_text(json_build_object('k', k, 'g', g)) x(x)
        ("json_each", {
            let each = SetFunc::by_oid(3959).expect("json_each_text");
            summed(
                scan(vec![1, 2], None),
                each,
                vec![object(3200, SqlType::JSON)],
            )
        }),
        // SELECT count(*), sum(x.k) FROM t, json_to_record(json_build_object('k', k, 'g', g)) x(k int, g int)
        ("json_record", {
            let record = SetFunc::by_oid(3204).expect("json_to_record");
            let args = vec![object(3200, SqlType::JSON), names()];
            summed(scan(vec![1, 2], None), record, args)
        }),
        // SELECT count(*), sum(x.k) FROM t, jsonb_to_record(jsonb_build_object('k', k, 'g', g)) x(k int, g int)
        ("jsonb_record", {
            let record = SetFunc::by_oid(3490).expect("jsonb_to_record");
            let args = vec![object(3273, SqlType::JSONB), names()];
            summed(scan(vec![1, 2], None), record, args)
        }),
        // SELECT count(*), count(x) FROM t, jsonb_array_elements(jsonb_build_array(k, g)) x
        ("jsonb_elements", {
            let array = Expr::Array {
                op: ArrayOp::Call(ArrayFunc::by_oid(3271).expect("jsonb_build_array")),
                args: vec![Expr::Column(0), Expr::Column(1)],
                ty: SqlType::JSONB,
            };
            let elements = SetFunc::by_oid(3219).expect("jsonb_array_elements");
            summed(scan(vec![1, 2], None), elements, vec![array])
        }),
        // SELECT g, array_agg(id) FROM t GROUP BY g
        ("array_agg", gathered(vec![2, 0], AggFunc::ArrayAgg, None)),
        // SELECT g, array_agg(id ORDER BY v) FROM t GROUP BY g
        (
            "array_agg_order",
            gathered(vec![2, 0, 3], AggFunc::ArrayAgg, Some(2)),
        ),
        // SELECT g, string_agg(s, ',') FROM t GROUP BY g
        ("string_agg", gathered(vec![2, 4], AggFunc::StringAgg, None)),
        // SELECT g, string_agg(s, ',' ORDER BY s) FROM t GROUP BY g
        (
            "string_agg_order",
            gathered(vec![2, 4], AggFunc::StringAgg, Some(1)),
        ),
        // SELECT g, json_agg(s) FROM t GROUP BY g, and the others.
        ("json_agg", gathered(vec![2, 4], json("json_agg"), None)),
        ("jsonb_agg", gathered(vec![2, 4], json("jsonb_agg"), None)),
        // SELECT g, json_object_agg(id, s) FROM t GROUP BY g, and the other.
        (
            "json_object_agg",
            gathered(vec![2, 0, 4], json("json_object_agg"), None),
        ),
        (
            "jsonb_object_agg",
            gathered(vec![2, 0, 4], json("jsonb_object_agg"), None),
        ),
        // SELECT g, percentile_cont(0.5) WITHIN GROUP (ORDER BY v) FROM t GROUP BY g
        ("percentile", within(vec![2, 3], Ordered::Cont, half())),
        // SELECT g, percentile_disc(0.5) WITHIN GROUP (ORDER BY s) FROM t GROUP BY g
        ("percentile_text", within(vec![2, 4], Ordered::Disc, half())),
        // SELECT g, mode() WITHIN GROUP (ORDER BY k) FROM t GROUP BY g
        ("mode", within(vec![2, 1], Ordered::Mode, vec![])),
        // SELECT g, rank(0.5) WITHIN GROUP (ORDER BY v) FROM t GROUP BY g
        ("rank", within(vec![2, 3], Ordered::Rank, half())),
        // SELECT g, dense_rank(0.5) WITHIN GROUP (ORDER BY v) FROM t GROUP BY g
        ("dense_rank", within(vec![2, 3], Ordered::DenseRank, half())),
        // SELECT count(*), sum(k), avg(v), max(s) FROM t
        (
            "plain_agg",
            PhysicalPlan::HashAggregate {
                input: scan(vec![1, 3, 4], None),
                group_by: vec![],
                aggs: vec![
                    (AggExpr::new(AggFunc::CountStar, None), "count".into()),
                    (
                        AggExpr::new(AggFunc::Sum, Some(Expr::Column(0))),
                        "sum".into(),
                    ),
                    (
                        AggExpr::new(AggFunc::Avg, Some(Expr::Column(1))),
                        "avg".into(),
                    ),
                    (
                        AggExpr::new(AggFunc::Max, Some(Expr::Column(2))),
                        "max".into(),
                    ),
                ],
            },
        ),
        // SELECT stddev(k), var_pop(g), bit_xor(k) FROM t
        ("spread_int", {
            let of = |f, c| (AggExpr::new(f, Some(Expr::Column(c))), "x".into());
            PhysicalPlan::HashAggregate {
                input: scan(vec![1, 2], None),
                group_by: vec![],
                aggs: vec![
                    of(AggFunc::StddevSamp, 0),
                    of(AggFunc::VarPop, 1),
                    of(AggFunc::BitXor, 0),
                ],
            }
        }),
        // SELECT g, stddev(v), corr(v, v) FROM t GROUP BY g
        ("spread_float", {
            let v = || Expr::Column(1);
            PhysicalPlan::HashAggregate {
                input: scan(vec![2, 3], None),
                group_by: vec![(Expr::Column(0), "g".into())],
                aggs: vec![
                    (AggExpr::new(AggFunc::StddevSamp, Some(v())), "x".into()),
                    (AggExpr::regr(Regr::Corr, v(), v()), "x".into()),
                ],
            }
        }),
        // SELECT stddev(k::numeric) FROM t
        ("spread_numeric", {
            let k = Expr::Column(0).cast(SqlType::NUMERIC);
            PhysicalPlan::HashAggregate {
                input: scan(vec![1], None),
                group_by: vec![],
                aggs: vec![(AggExpr::new(AggFunc::StddevSamp, Some(k)), "x".into())],
            }
        }),
        // SELECT count(*) FROM t a JOIN t b ON a.id = b.id
        (
            "hash_join_1m",
            PhysicalPlan::HashAggregate {
                input: Box::new(PhysicalPlan::HashJoin {
                    left: scan(vec![0], None),
                    right: scan(vec![0], None),
                    kind: JoinKind::Inner,
                    keys: vec![(Expr::Column(0), Expr::Column(0))],
                    residual: None,
                }),
                group_by: vec![],
                aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "count".into())],
            },
        ),
        // SELECT count(*), sum(b.v) FROM t a JOIN t b ON a.g = b.k WHERE b.id < 1000
        (
            "join_fanout",
            PhysicalPlan::HashAggregate {
                input: Box::new(PhysicalPlan::HashJoin {
                    left: scan(vec![2], None),
                    right: scan(
                        vec![1, 3],
                        Some(Expr::Column(0).binary(BinaryOp::Lt, Expr::lit(Datum::Int8(1_000)))),
                    ),
                    kind: JoinKind::Inner,
                    keys: vec![(Expr::Column(0), Expr::Column(0))],
                    residual: None,
                }),
                group_by: vec![],
                aggs: vec![
                    (AggExpr::new(AggFunc::CountStar, None), "count".into()),
                    (
                        AggExpr::new(AggFunc::Sum, Some(Expr::Column(2))),
                        "sum".into(),
                    ),
                ],
            },
        ),
        // SELECT count(*) FROM t a WHERE EXISTS (SELECT 1 FROM t b WHERE b.id = a.k)
        (
            "semi_join",
            PhysicalPlan::HashAggregate {
                input: Box::new(PhysicalPlan::HashJoin {
                    left: scan(vec![1], None),
                    right: scan(vec![0], None),
                    kind: JoinKind::Semi,
                    keys: vec![(
                        Expr::Column(0).cast(crate::types::SqlType::INT8),
                        Expr::Column(0),
                    )],
                    residual: None,
                }),
                group_by: vec![],
                aggs: vec![(AggExpr::new(AggFunc::CountStar, None), "count".into())],
            },
        ),
        // SELECT count(*) FROM t a WHERE a.id < 200000 AND NOT EXISTS
        //   (SELECT 1 FROM t b WHERE b.g = a.g AND b.v > a.v)
        (
            "anti_residual",
            anti(
                200_000,
                Expr::Column(3).binary(BinaryOp::Gt, Expr::Column(1)),
            ),
        ),
        // SELECT count(*) FROM t a WHERE a.id < 20000 AND NOT EXISTS
        //   (SELECT 1 FROM t b WHERE b.g = a.g AND b.v > a.v + 1)
        (
            "anti_never",
            anti(
                20_000,
                Expr::Column(3).binary(
                    BinaryOp::Gt,
                    Expr::Column(1).binary(BinaryOp::Add, Expr::lit(Datum::Float8(1.0))),
                ),
            ),
        ),
    ]
}
