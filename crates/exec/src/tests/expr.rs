//! Expression typing against Postgres 17's operators and functions.

use super::plan::t;
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr, Func, UnaryOp};
use crate::types::{Datum, SqlType};

#[test]
fn expression_types_follow_postgres_operators() {
    let s = t().columns;
    let ty = |e: Expr| e.ty(&s);
    assert_eq!(
        ty(Expr::col(1).binary(BinaryOp::Add, Expr::lit(Datum::Int4(1)))).unwrap(),
        SqlType::INT4
    );
    assert_eq!(
        ty(Expr::col(2).binary(BinaryOp::Lt, Expr::lit(Datum::Float8(1.0)))).unwrap(),
        SqlType::BOOL
    );
    assert_eq!(
        ty(Expr::col(3).binary(BinaryOp::Concat, Expr::col(5))).unwrap(),
        SqlType::TEXT
    );
    assert_eq!(
        ty(Expr::col(3).binary(BinaryOp::Eq, Expr::col(5))).unwrap(),
        SqlType::BOOL
    );
    assert_eq!(
        ty(Expr::col(3).binary(BinaryOp::Like, Expr::col(5))).unwrap(),
        SqlType::BOOL
    );
    assert_eq!(ty(Expr::col(1).unary(UnaryOp::Neg)).unwrap(), SqlType::INT4);
    assert_eq!(
        ty(Expr::col(1).unary(UnaryOp::IsNull)).unwrap(),
        SqlType::BOOL
    );
    assert_eq!(ty(Expr::col(4).unary(UnaryOp::Not)).unwrap(), SqlType::BOOL);
    assert_eq!(ty(Expr::col(1).cast(SqlType::TEXT)).unwrap(), SqlType::TEXT);
    assert_eq!(
        ty(Expr::col(1).cast(SqlType::numeric(10, 2))).unwrap(),
        SqlType::numeric(10, 2)
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::Substr,
            args: vec![Expr::col(3), Expr::lit(Datum::Int4(2))]
        })
        .unwrap(),
        SqlType::TEXT
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::Abs,
            args: vec![Expr::col(0)]
        })
        .unwrap(),
        SqlType::INT8
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::CharLength,
            args: vec![Expr::col(5)]
        })
        .unwrap(),
        SqlType::INT4
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::Round,
            args: vec![Expr::col(2)]
        })
        .unwrap(),
        SqlType::FLOAT8
    );
    let case = Expr::Case {
        operand: None,
        whens: vec![(Expr::col(4), Expr::col(3))],
        otherwise: Some(Box::new(Expr::null(SqlType::TEXT))),
    };
    assert_eq!(ty(case).unwrap(), SqlType::TEXT);
    let simple = Expr::Case {
        operand: Some(Box::new(Expr::col(1))),
        whens: vec![
            (Expr::lit(Datum::Int4(1)), Expr::col(5)),
            (Expr::lit(Datum::Int4(2)), Expr::col(3)),
        ],
        otherwise: None,
    };
    assert_eq!(ty(simple).unwrap(), SqlType::TEXT);
    let inl = Expr::InList {
        arg: Box::new(Expr::col(1)),
        list: vec![Expr::lit(Datum::Int4(1))],
        negated: true,
    };
    assert_eq!(ty(inl).unwrap(), SqlType::BOOL);
    assert_eq!(
        ty(Expr::Coalesce(vec![
            Expr::null(SqlType::INT4),
            Expr::col(1)
        ]))
        .unwrap(),
        SqlType::INT4
    );
    assert_eq!(
        ty(Expr::NullIf {
            left: Box::new(Expr::col(1)),
            right: Box::new(Expr::lit(Datum::Int4(0)))
        })
        .unwrap(),
        SqlType::INT4
    );
    assert_eq!(
        ty(Expr::And(vec![Expr::col(4), Expr::col(4)])).unwrap(),
        SqlType::BOOL
    );
    assert_eq!(
        ty(Expr::Param {
            index: 1,
            ty: SqlType::INT8
        })
        .unwrap(),
        SqlType::INT8
    );
}

#[test]
fn expression_type_errors_carry_postgres_sqlstates() {
    let s = t().columns;
    let st = |e: Expr| e.ty(&s).unwrap_err().state;
    assert_eq!(st(Expr::col(9)), SqlState::UndefinedColumn);
    assert_eq!(
        st(Expr::col(1).binary(BinaryOp::Add, Expr::col(0))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::col(2).binary(BinaryOp::Mod, Expr::col(2))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::col(1).binary(BinaryOp::Eq, Expr::col(3))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::col(1).binary(BinaryOp::Like, Expr::col(3))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::col(1).binary(BinaryOp::Concat, Expr::col(3))),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::col(3).unary(UnaryOp::Neg)),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::col(1).unary(UnaryOp::Not)),
        SqlState::DatatypeMismatch
    );
    assert_eq!(
        st(Expr::And(vec![Expr::col(4), Expr::col(1)])),
        SqlState::DatatypeMismatch
    );
    assert_eq!(
        st(Expr::col(4).cast(SqlType::DATE)),
        SqlState::FeatureNotSupported
    );
    assert_eq!(
        st(Expr::Func {
            func: Func::Lower,
            args: vec![Expr::col(1)]
        }),
        SqlState::UndefinedFunction
    );
    assert_eq!(
        st(Expr::Literal {
            value: Datum::Int8(1),
            ty: SqlType::INT4
        }),
        SqlState::DatatypeMismatch
    );
    let mixed = Expr::Coalesce(vec![Expr::col(1), Expr::col(3)]);
    assert_eq!(st(mixed), SqlState::DatatypeMismatch);
    assert_eq!(st(Expr::Coalesce(vec![])), SqlState::DatatypeMismatch);
    let empty_case = Expr::Case {
        operand: None,
        whens: vec![],
        otherwise: None,
    };
    assert_eq!(st(empty_case), SqlState::DatatypeMismatch);
    let bad_when = Expr::Case {
        operand: None,
        whens: vec![(Expr::col(1), Expr::col(1))],
        otherwise: None,
    };
    assert_eq!(st(bad_when), SqlState::DatatypeMismatch);
    let bad_in = Expr::InList {
        arg: Box::new(Expr::col(1)),
        list: vec![Expr::col(3)],
        negated: false,
    };
    assert_eq!(st(bad_in), SqlState::UndefinedFunction);
}

#[test]
fn nullability_is_conservative_but_exact_where_postgres_guarantees_it() {
    let s = t().columns;
    assert!(!Expr::col(0).nullable(&s));
    assert!(Expr::col(1).nullable(&s));
    assert!(!Expr::col(1).unary(UnaryOp::IsNull).nullable(&s));
    assert!(
        !Expr::col(1)
            .binary(BinaryOp::IsDistinctFrom, Expr::col(1))
            .nullable(&s)
    );
    assert!(!Expr::Coalesce(vec![Expr::col(1), Expr::col(0).cast(SqlType::INT4)]).nullable(&s));
    assert!(Expr::Coalesce(vec![Expr::col(1), Expr::col(1)]).nullable(&s));
    assert!(
        !Expr::col(0)
            .binary(BinaryOp::Add, Expr::col(0))
            .nullable(&s)
    );
    assert!(
        Expr::col(0)
            .binary(BinaryOp::Add, Expr::null(SqlType::INT8))
            .nullable(&s)
    );
    let no_else = Expr::Case {
        operand: None,
        whens: vec![(Expr::col(4), Expr::col(0))],
        otherwise: None,
    };
    assert!(no_else.nullable(&s));
    assert!(
        Expr::Param {
            index: 1,
            ty: SqlType::INT4
        }
        .nullable(&s)
    );
}
