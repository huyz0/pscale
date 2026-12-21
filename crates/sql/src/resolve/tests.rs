//! Resolution checked against Postgres 17's answers.

use super::*;
use crate::types::*;

fn op(l: Oid, name: &str, r: Oid) -> SqlResult<(Oid, Oid, Oid)> {
    oper(name, Some(l), r).map(|o| (o.left, o.right, o.result))
}

#[test]
fn operators_resolve_as_postgres() {
    assert_eq!(op(INT4, "=", INT4).unwrap(), (INT4, INT4, BOOL));
    assert_eq!(op(INT4, "+", INT8).unwrap(), (INT4, INT8, INT8));
    assert_eq!(op(INT4, "+", UNKNOWN).unwrap(), (INT4, INT4, INT4));
    assert_eq!(op(UNKNOWN, "=", UNKNOWN).unwrap(), (TEXT, TEXT, BOOL));
    assert_eq!(op(INT4, "+", NUMERIC).unwrap(), (NUMERIC, NUMERIC, NUMERIC));
    assert_eq!(op(INT4, "*", FLOAT8).unwrap(), (FLOAT8, FLOAT8, FLOAT8));
    assert_eq!(op(VARCHAR, "=", TEXT).unwrap(), (TEXT, TEXT, BOOL));
    assert_eq!(op(DATE, "<", TIMESTAMPTZ).unwrap().2, BOOL);
    let e = op(INT4, "=", TEXT).unwrap_err();
    assert_eq!(e.code, SqlState::UNDEFINED_FUNCTION);
    assert_eq!(e.message, "operator does not exist: integer = text");
    let e = op(UNKNOWN, "+", UNKNOWN).unwrap_err();
    assert_eq!(e.code, SqlState::AMBIGUOUS_FUNCTION);
    assert_eq!(e.message, "operator is not unique: unknown + unknown");
    assert_eq!(oper("-", None, INT4).unwrap().result, INT4);
    assert_eq!(op(TEXT, "||", INT4).unwrap().1, 2776);
}

#[test]
fn functions_resolve_as_postgres() {
    assert_eq!(func("abs", &[INT4]).unwrap().result, INT4);
    assert_eq!(func("sum", &[INT4]).unwrap().result, INT8);
    assert_eq!(func("avg", &[INT8]).unwrap().result, NUMERIC);
    assert_eq!(func("lower", &[UNKNOWN]).unwrap().result, TEXT);
    assert_eq!(func("count", &[INT4]).unwrap().args, vec![ANY]);
    let e = func("nosuch", &[INT4]).unwrap_err();
    assert_eq!(e.message, "function nosuch(integer) does not exist");
    assert_eq!(func("round", &[INT4]).unwrap().args, vec![FLOAT8]);
}

#[test]
fn common_types_and_casts() {
    assert_eq!(select_common(&[INT4, INT8]), Some(INT8));
    assert_eq!(select_common(&[INT4, NUMERIC, FLOAT8]), Some(FLOAT8));
    assert_eq!(select_common(&[UNKNOWN, UNKNOWN]), Some(TEXT));
    assert_eq!(select_common(&[UNKNOWN, INT2]), Some(INT2));
    let e = select_common_type(&[INT4, TEXT], "CASE").unwrap_err();
    assert_eq!(e.message, "CASE types integer and text cannot be matched");
    assert_eq!(
        coercion_path(INT4, INT8, Ctx::Implicit),
        Some(Path::Func(481))
    );
    assert_eq!(coercion_path(INT8, INT4, Ctx::Implicit), None);
    assert!(coercion_path(INT8, INT4, Ctx::Assignment).is_some());
    assert_eq!(coercion_path(INT4, TEXT, Ctx::Assignment), Some(Path::Io));
    assert_eq!(coercion_path(TEXT, INT4, Ctx::Assignment), None);
    assert_eq!(coercion_path(TEXT, INT4, Ctx::Explicit), Some(Path::Io));
    assert_eq!(
        coercion_path(VARCHAR, TEXT, Ctx::Implicit),
        Some(Path::Relabel)
    );
    assert_eq!(resolve_polymorphic(2283, &[INT4], &[2283]).unwrap(), INT4);
}
