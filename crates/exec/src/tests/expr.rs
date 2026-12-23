//! Expression typing against Postgres 17's operators and functions.

use super::plan::t;
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr, Func, UnaryOp};
use crate::scalar::eval::{Env, eval_row};
use crate::types::{Datum, Field, SqlType, TypeKind};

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
            func: Func::named("substr", &[TypeKind::Text, TypeKind::Int4]).unwrap(),
            args: vec![Expr::col(3), Expr::lit(Datum::Int4(2))]
        })
        .unwrap(),
        SqlType::TEXT
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::named("abs", &[TypeKind::Int8]).unwrap(),
            args: vec![Expr::col(0)]
        })
        .unwrap(),
        SqlType::INT8
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::named("char_length", &[TypeKind::Text]).unwrap(),
            args: vec![Expr::col(5)]
        })
        .unwrap(),
        SqlType::INT4
    );
    assert_eq!(
        ty(Expr::Func {
            func: Func::named("round", &[TypeKind::Float8]).unwrap(),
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
            func: Func::named("lower", &[TypeKind::Text]).unwrap(),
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
    // `x IN (...)` is null when `x` is, or when no candidate matches and
    // one is null.
    let in_list = |arg: Expr, item: Expr| Expr::InList {
        arg: Box::new(arg),
        list: vec![Expr::lit(Datum::Int8(1)), item],
        negated: false,
    };
    assert!(in_list(Expr::col(1), Expr::lit(Datum::Int8(2))).nullable(&s));
    assert!(in_list(Expr::col(0), Expr::null(SqlType::INT8)).nullable(&s));
    assert!(!in_list(Expr::col(0), Expr::lit(Datum::Int8(2))).nullable(&s));
}

/// A negation is as nullable as its argument, and a `CASE` is nullable
/// when any result is, even with a non-null `ELSE`.
#[test]
fn negation_and_case_results_carry_their_arguments_nulls() {
    let s = t().columns;
    assert!(Expr::col(1).unary(UnaryOp::Neg).nullable(&s));
    assert!(!Expr::col(0).unary(UnaryOp::Neg).nullable(&s));
    assert!(Expr::col(4).unary(UnaryOp::Not).nullable(&s));
    let case = |then: usize| Expr::Case {
        operand: None,
        whens: vec![(Expr::col(4), Expr::col(then))],
        otherwise: Some(Box::new(Expr::col(0))),
    };
    assert!(case(1).nullable(&s));
    assert!(!case(0).nullable(&s));
}

/// Every kind is cast to and from text, and few to another.
#[test]
fn casts_are_those_of_postgres() {
    use crate::expr::can_cast;
    use crate::types::TypeKind::{Int4, Json, Jsonb, Text, Varchar};
    assert!(can_cast(Int4, Text) && can_cast(Text, Int4));
    assert!(can_cast(Jsonb, Text) && can_cast(Varchar, Json));
    assert!(can_cast(Jsonb, Json) && can_cast(Json, Jsonb));
    assert!(can_cast(Jsonb, Int4) && !can_cast(Json, Int4) && !can_cast(Int4, Jsonb));
    // `oid` converts to and from the integers and strings alone, `uuid`
    // and `bytea` the strings.
    use crate::types::TypeKind::{Bytea, Float4, Oid, Uuid};
    assert!(can_cast(Int4, Oid) && can_cast(Oid, Text));
    assert!(!can_cast(Oid, Float4) && !can_cast(Numeric, Oid));
    assert!(!can_cast(Oid, crate::types::TypeKind::Int2));
    for t in [Bytea, Uuid] {
        assert!(can_cast(t, Text) && can_cast(Varchar, t), "{t:?}");
        assert!(!can_cast(t, Int4) && !can_cast(Int4, t), "{t:?}");
    }
    assert!(!can_cast(Bytea, Uuid));
    // Postgres has no cast between a number and a date or a boolean,
    // `integer` and `boolean` aside.
    use crate::types::TypeKind::{Bool, Date, Float8, Int8, Numeric};
    for n in [Int8, Float8, Numeric] {
        assert!(!can_cast(n, Date) && !can_cast(Date, n), "{n:?}");
        assert!(!can_cast(n, Bool), "{n:?}");
    }
    assert!(can_cast(Int4, Bool) && can_cast(Numeric, Int8));
}

/// A null literal after the first argument of `COALESCE` or a `CASE`
/// adopts the type before it: the planner types a bare `NULL` as `text`,
/// which must not turn `COALESCE(x, NULL)` into a type mismatch.
#[test]
fn a_null_literal_takes_the_common_type() {
    let s = t().columns;
    let c = Expr::Coalesce(vec![Expr::col(0), Expr::null(SqlType::TEXT)]);
    assert_eq!(c.ty(&s).unwrap(), Expr::col(0).ty(&s).unwrap());
    let case = Expr::Case {
        operand: None,
        whens: vec![(Expr::col(4), Expr::col(0))],
        otherwise: Some(Box::new(Expr::null(SqlType::DATE))),
    };
    assert_eq!(case.ty(&s).unwrap(), Expr::col(0).ty(&s).unwrap());
}

/// A list that is one for every row becomes one array, not only of literals; what may differ
/// from row to row stays a list.
#[test]
fn a_list_that_is_the_same_for_each_row_is_an_array() {
    let schema = [
        Field::new("a", SqlType::INT4, true),
        Field::new("b", SqlType::INT4, true),
    ];
    let param = |index| Expr::Param {
        index,
        ty: SqlType::INT4,
    };
    let one = || Expr::lit(Datum::Int4(1));
    let random = Expr::Func {
        func: Func::named("random", &[TypeKind::Int4, TypeKind::Int4]).unwrap(),
        args: vec![one(), one()],
    };
    let double = param(2).binary(BinaryOp::Add, param(2));
    let cases = [
        (vec![one(), one()], true),
        (vec![param(1), one(), double], true),
        (vec![param(1), Expr::col(1)], false),
        (vec![param(1), random], false),
    ];
    for (list, array) in cases {
        for negated in [false, true] {
            let e = Expr::InList {
                arg: Box::new(Expr::col(0)),
                list: list.clone(),
                negated,
            };
            let folded = e.fold(&schema).unwrap();
            assert_eq!(matches!(folded, Expr::Array { .. }), array, "{folded:?}");
            assert_eq!(folded.ty(&schema).unwrap(), SqlType::BOOL);
            let params = [Datum::Int4(5), Datum::Int4(3)];
            let env = Env {
                params: &params,
                ..Env::default()
            };
            if array {
                for x in [Datum::Null, Datum::Int4(1), Datum::Int4(5), Datum::Int4(6)] {
                    let row = [x, Datum::Null];
                    let want = eval_row(&e, &row, &env).unwrap();
                    assert_eq!(eval_row(&folded, &row, &env).unwrap(), want);
                }
            }
        }
    }
}

/// `op ANY` and `op ALL` over an array of a few columns and constants are comparisons in a chain,
/// whose answer is the array's, null or not; what may fail stays an array.
#[test]
fn any_of_a_few_columns_makes_no_array() {
    use crate::arrays::{ArrayOp, Test};
    let int = |name| Field::new(name, SqlType::INT4, true);
    let schema = [
        int("x"),
        int("a"),
        int("b"),
        Field::new("c", SqlType::INT8, true),
    ];
    let test = |op, all, items: Vec<Expr>| Expr::Array {
        op: ArrayOp::Any {
            test: Test::Op(op),
            all,
        },
        args: vec![
            Expr::col(0),
            Expr::Array {
                op: ArrayOp::Build { nested: false },
                args: items,
                ty: SqlType::of(TypeKind::Int4.array().unwrap()),
            },
        ],
        ty: SqlType::BOOL,
    };
    let two = || Expr::lit(Datum::Int4(2));
    let fails = two().binary(BinaryOp::Div, Expr::col(1));
    let wide = |n| (0..n).map(|_| Expr::col(1)).collect();
    let cases = [
        (vec![Expr::col(1), two(), Expr::col(2)], true),
        (vec![Expr::col(1), Expr::null(SqlType::INT4)], true),
        (wide(8), true),
        (wide(9), false),
        (wide(1), false),
        (vec![two(), two()], false),
        (vec![Expr::col(1), fails], false),
    ];
    let some = [Datum::Null, Datum::Int4(1), Datum::Int4(2), Datum::Int4(3)];
    for (items, chain) in cases {
        for (op, all) in [(BinaryOp::Eq, false), (BinaryOp::Lt, true)] {
            let e = test(op, all, items.clone());
            let folded = e.fold(&schema).unwrap();
            let chained = match all {
                true => matches!(folded, Expr::And(_)),
                false => matches!(folded, Expr::Or(_)),
            };
            assert_eq!(chained, chain, "{folded:?}");
            for i in (0..64).filter(|_| chain) {
                let pick = |by: usize| some[i / by % 4].clone();
                let row = [pick(1), pick(4), pick(16)];
                let want = eval_row(&e, &row, &Env::default()).unwrap();
                assert_eq!(eval_row(&folded, &row, &Env::default()).unwrap(), want);
            }
        }
    }
}
