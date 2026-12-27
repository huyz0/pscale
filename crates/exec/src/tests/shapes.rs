//! Every plan node and expression shape through the generic walkers
//! (`exprs`, `children`, `nullable`, SQL rendering), so a new variant that
//! a walker forgets fails here.

use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr, Func, UnaryOp};
use crate::plan::{IndexRef, JoinKind, KeyBound, PhysicalPlan, SortKey, TableRef};
use crate::testgen::sql;
use crate::types::{Datum, Field, SqlType, TypeKind};

fn table() -> TableRef {
    TableRef {
        alias: None,
        id: 1,
        name: "t".into(),
        columns: vec![
            Field::new("a", SqlType::INT4, false),
            Field::new("b", SqlType::TEXT, true),
        ],
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
    }
}

fn scan() -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![0, 1],
        filter: Some(Expr::col(0).binary(BinaryOp::Gt, int(0))),
    })
}

fn int(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

/// Each node with the number of expressions it holds and of inputs.
#[test]
fn every_node_lists_its_expressions_and_inputs() {
    let named = |e: Expr| vec![(e, "x".to_string())];
    let nodes: Vec<(PhysicalPlan, usize, usize)> = vec![
        (
            PhysicalPlan::Values {
                schema: vec![Field::new("v", SqlType::INT4, false)],
                rows: vec![vec![int(1)], vec![int(2)]],
            },
            2,
            0,
        ),
        (*scan(), 1, 0),
        (
            PhysicalPlan::IndexScan {
                table: table(),
                index: IndexRef {
                    id: 2,
                    name: "i".into(),
                    columns: vec![0],
                    unique: false,
                },
                lo: Some(KeyBound {
                    values: vec![int(1)],
                    inclusive: true,
                }),
                hi: Some(KeyBound {
                    values: vec![int(9)],
                    inclusive: false,
                }),
                not_null: false,
                backward: false,
                ordered: false,
                projection: vec![0],
                filter: None,
            },
            2,
            0,
        ),
        (
            PhysicalPlan::PkGet {
                table: table(),
                key: vec![int(3)],
                projection: vec![1],
                filter: Some(Expr::lit(Datum::Bool(true))),
            },
            2,
            0,
        ),
        (
            PhysicalPlan::Filter {
                input: scan(),
                predicate: Expr::lit(Datum::Bool(true)),
            },
            1,
            1,
        ),
        (
            PhysicalPlan::Project {
                input: scan(),
                exprs: named(Expr::col(1)),
            },
            1,
            1,
        ),
        (
            PhysicalPlan::HashAggregate {
                input: scan(),
                group_by: named(Expr::col(1)),
                aggs: vec![(
                    AggExpr {
                        filter: Some(Expr::lit(Datum::Bool(true))),
                        ..AggExpr::new(AggFunc::Sum, Some(Expr::col(0)))
                    },
                    "s".into(),
                )],
            },
            3,
            1,
        ),
        (
            PhysicalPlan::Sort {
                input: scan(),
                keys: vec![SortKey::asc(Expr::col(0)), SortKey::desc(Expr::col(1))],
            },
            2,
            1,
        ),
        (
            PhysicalPlan::Limit {
                input: scan(),
                limit: Some(Expr::lit(Datum::Int8(5))),
                offset: None,
            },
            1,
            1,
        ),
        (
            PhysicalPlan::HashJoin {
                left: scan(),
                right: scan(),
                kind: JoinKind::Inner,
                keys: vec![(Expr::col(0), Expr::col(0))],
                residual: None,
            },
            2,
            2,
        ),
        (
            PhysicalPlan::NestedLoopJoin {
                left: scan(),
                right: scan(),
                kind: JoinKind::Left,
                predicate: None,
            },
            0,
            2,
        ),
        (
            PhysicalPlan::Insert {
                table: table(),
                columns: vec![0, 1],
                source: scan(),
                returning: named(Expr::col(0)),
                check: None,
                conflict: None,
            },
            1,
            1,
        ),
        (
            PhysicalPlan::Update {
                merge: None,
                table: table(),
                assignments: vec![(1, Expr::lit(Datum::Text("z".into())))],
                source: scan(),
                returning: vec![],
                check: None,
                joined: None,
            },
            1,
            1,
        ),
        (
            PhysicalPlan::Delete {
                table: table(),
                source: scan(),
                returning: named(Expr::col(1)),
                joined: None,
            },
            1,
            1,
        ),
    ];
    for (node, exprs, inputs) in &nodes {
        assert_eq!(node.exprs().len(), *exprs, "{node:?}");
        assert_eq!(node.children().len(), *inputs, "{node:?}");
        assert!(node.schema().is_ok(), "{node:?}");
    }
}

/// Every expression shape: whether it can be null, and its SQL.
#[test]
fn every_expression_shape_has_nullability_and_sql() {
    let input = [
        Field::new("a", SqlType::INT4, false),
        Field::new("b", SqlType::TEXT, true),
    ];
    let a = || Expr::col(0);
    let b = || Expr::col(1);
    let t = || Expr::lit(Datum::Bool(true));
    let cases: Vec<(Expr, bool, &str)> = vec![
        (a(), false, "\"a\""),
        (b(), true, "\"b\""),
        (Expr::null(SqlType::INT4), true, "NULL::integer"),
        (
            Expr::Param {
                index: 1,
                ty: SqlType::INT4,
            },
            true,
            "'7'::integer",
        ),
        (
            Expr::InitRef {
                index: 0,
                ty: SqlType::INT4,
            },
            true,
            "init 0",
        ),
        (
            Expr::Unary {
                op: UnaryOp::Neg,
                arg: Box::new(a()),
            },
            false,
            "(- \"a\")",
        ),
        (
            Expr::Unary {
                op: UnaryOp::Not,
                arg: Box::new(t()),
            },
            false,
            "(NOT 't'::boolean)",
        ),
        (
            Expr::Unary {
                op: UnaryOp::IsNull,
                arg: Box::new(b()),
            },
            false,
            "IS NULL",
        ),
        (
            Expr::Unary {
                op: UnaryOp::IsNotNull,
                arg: Box::new(b()),
            },
            false,
            "IS NOT NULL",
        ),
        (
            Expr::Unary {
                op: UnaryOp::IsTrue,
                arg: Box::new(t()),
            },
            false,
            "IS TRUE",
        ),
        (
            Expr::Unary {
                op: UnaryOp::IsNotTrue,
                arg: Box::new(t()),
            },
            false,
            "IS NOT TRUE",
        ),
        (
            Expr::Unary {
                op: UnaryOp::IsFalse,
                arg: Box::new(t()),
            },
            false,
            "IS FALSE",
        ),
        (
            Expr::Unary {
                op: UnaryOp::IsNotFalse,
                arg: Box::new(t()),
            },
            false,
            "IS NOT FALSE",
        ),
        (
            a().binary(BinaryOp::IsDistinctFrom, int(1)),
            false,
            "IS DISTINCT FROM",
        ),
        (
            a().binary(BinaryOp::IsNotDistinctFrom, int(1)),
            false,
            "IS NOT DISTINCT FROM",
        ),
        (b().binary(BinaryOp::Concat, b()), true, "||"),
        (b().binary(BinaryOp::NotLike, b()), true, "NOT LIKE"),
        (b().binary(BinaryOp::ILike, b()), true, "ILIKE"),
        (Expr::And(vec![t(), t()]), false, " AND "),
        (
            Expr::Or(vec![t(), b().binary(BinaryOp::Eq, b())]),
            true,
            " OR ",
        ),
        (
            Expr::Func {
                func: Func::named("upper", &[TypeKind::Text]).unwrap(),
                args: vec![b()],
            },
            true,
            "upper(",
        ),
        (
            Expr::Cast {
                arg: Box::new(a()),
                to: SqlType::TEXT,
            },
            false,
            "CAST(",
        ),
        (
            Expr::Case {
                operand: Some(Box::new(a())),
                whens: vec![(int(1), b())],
                otherwise: None,
            },
            true,
            "CASE \"a\" WHEN",
        ),
        (
            Expr::Case {
                operand: None,
                whens: vec![(t(), a())],
                otherwise: Some(Box::new(int(0))),
            },
            false,
            " ELSE ",
        ),
        (
            Expr::InList {
                arg: Box::new(a()),
                list: vec![int(1), int(2)],
                negated: true,
            },
            false,
            "NOT IN (",
        ),
        (
            Expr::InList {
                arg: Box::new(a()),
                list: vec![int(1)],
                negated: false,
            },
            false,
            " IN (",
        ),
        (
            Expr::Coalesce(vec![b(), Expr::lit(Datum::Text("x".into()))]),
            false,
            "COALESCE(",
        ),
        (Expr::Coalesce(vec![b(), b()]), true, "COALESCE("),
        (
            Expr::NullIf {
                left: Box::new(a()),
                right: Box::new(int(1)),
            },
            true,
            "NULLIF(",
        ),
    ];
    for (e, nullable, sql_part) in cases {
        assert_eq!(e.nullable(&input), nullable, "{e:?}");
        let s = sql::expr(&e, &input, &[Datum::Int4(7)]);
        assert!(s.contains(sql_part), "{s} lacks {sql_part}");
    }
    let aggs = [
        AggFunc::Count,
        AggFunc::Sum,
        AggFunc::Avg,
        AggFunc::Min,
        AggFunc::Max,
    ];
    for f in aggs {
        assert!(AggExpr::new(f, Some(a())).ty(&input).is_ok(), "{f:?}");
    }
}

/// A table and its rows as Postgres DDL and DML, quotes escaped.
#[test]
fn tables_render_as_sql() {
    let schema = [
        Field::new("a", SqlType::INT4, true),
        Field::new("b", SqlType::TEXT, true),
    ];
    let s = sql::table(
        "t",
        &schema,
        &[
            vec![Datum::Int4(1), Datum::Text("it's".into())],
            vec![Datum::Null, Datum::Null],
        ],
    );
    assert!(
        s.contains("CREATE TEMP TABLE t (rid integer, \"a\" integer, \"b\" text);"),
        "{s}"
    );
    assert!(s.contains("'it''s'::text"), "{s}");
    assert!(s.contains("NULL::integer"), "{s}");
    assert_eq!(sql::table("e", &schema, &[]).lines().count(), 1);
}

/// An operator on operand types it has no version for names the operator
/// as Postgres does, `42883`.
#[test]
fn undefined_operators_name_the_postgres_symbol() {
    let input = [Field::new("b", SqlType::BOOL, false)];
    for op in [
        BinaryOp::Add,
        BinaryOp::Sub,
        BinaryOp::Mul,
        BinaryOp::Div,
        BinaryOp::Mod,
        BinaryOp::Concat,
        BinaryOp::Like,
        BinaryOp::NotLike,
        BinaryOp::ILike,
        BinaryOp::NotILike,
    ] {
        let e = Expr::col(0).binary(op, Expr::lit(Datum::Date(1)));
        let err = e.ty(&input).unwrap_err();
        assert_eq!(
            err.state,
            crate::error::SqlState::UndefinedFunction,
            "{op:?}: {err:?}"
        );
    }
    // Postgres 17's messages, word for word.
    let msg = |e: Expr| e.ty(&input).unwrap_err().message;
    let date = || Expr::lit(Datum::Date(1));
    assert_eq!(
        msg(Expr::col(0).binary(BinaryOp::Add, date())),
        "operator does not exist: boolean + date"
    );
    assert_eq!(
        msg(Expr::col(0).binary(BinaryOp::Like, date())),
        "operator does not exist: boolean ~~ date"
    );
    assert_eq!(
        msg(Expr::col(0).unary(crate::expr::UnaryOp::Neg)),
        "operator does not exist: - boolean"
    );
}
