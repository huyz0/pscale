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

#[test]
fn io_casts_and_array_coercions_follow_the_catalog() {
    // pg_ndistinct to text is an implicit cast by I/O; json to jsonb an assignment one.
    assert_eq!(coercion_path(3361, TEXT, Ctx::Implicit), Some(Path::Io));
    assert_eq!(coercion_path(114, 3802, Ctx::Implicit), None);
    assert_eq!(coercion_path(114, 3802, Ctx::Assignment), Some(Path::Io));
    // int4[] to int8[] coerces element by element; mixing an array and a scalar does not.
    assert_eq!(coercion_path(1007, 1016, Ctx::Implicit), Some(Path::Io));
    assert_eq!(coercion_path(1016, 1007, Ctx::Implicit), None);
    assert_eq!(coercion_path(INT4, 1016, Ctx::Explicit), None);
    assert_eq!(coercion_path(1007, INT8, Ctx::Explicit), None);
    // point has element type float8 but is no array: `'(1,2)'::point::float8[]` is 42846.
    assert_eq!(coercion_path(600, 1022, Ctx::Explicit), None);
}

#[test]
fn polymorphic_families_agree_as_postgres() {
    let ok = |i: &[Oid], t: &[Oid]| can_coerce(i, t, Ctx::Implicit);
    // anyelement: one type for the whole family, arrays included.
    assert!(ok(&[INT4, INT4], &[2283, 2283]));
    assert!(!ok(&[INT4, INT8], &[2283, 2283]));
    assert!(ok(&[1007], &[2283]));
    // anyarray takes arrays only, and its element joins anyelement.
    assert!(ok(&[1007], &[2277]));
    assert!(!ok(&[INT4], &[2277]));
    assert!(!ok(&[600], &[2277]));
    assert!(ok(&[1007, INT4], &[2277, 2283]));
    assert!(!ok(&[1007, INT8], &[2277, 2283]));
    // anynonarray refuses arrays; anyenum refuses what is not an enum.
    assert!(ok(&[INT4], &[2776]));
    assert!(!ok(&[1007], &[2776]));
    assert!(!ok(&[INT4], &[3500]));
    // anyrange wants a range.
    assert!(ok(&[3904], &[3831]));
    assert!(!ok(&[INT4], &[3831]));
    // anycompatible: inputs need a common type, arrays allowed except for nonarray.
    assert!(ok(&[INT4, INT8], &[5077, 5077]));
    assert!(!ok(&[INT4, TEXT], &[5077, 5077]));
    assert!(ok(&[1007, 1007], &[5077, 5077]));
    assert!(ok(&[INT4], &[5079]));
    assert!(!ok(&[1007], &[5079]));
    assert!(ok(&[1007, INT8], &[5078, 5077]));
    assert!(!ok(&[INT4], &[5078]));
}

#[test]
fn candidates_are_chosen_as_func_select_candidate_does() {
    // A preferred type counts only in the input's own category: text is no match for int4.
    assert_eq!(select_candidate(&[INT4], &[&[TEXT], &[INT8]]), None);
    assert_eq!(select_candidate(&[INT4], &[&[FLOAT8], &[INT8]]), Some(0));
    // The unknown slot's categories conflict, so the unknown takes the known inputs' type:
    // only one candidate then fits.
    let ints: &[Oid] = &[INT8, INT8, INT8];
    let date: &[Oid] = &[INT8, INT8, DATE];
    let nums: &[Oid] = &[NUMERIC, NUMERIC, NUMERIC];
    assert_eq!(
        select_candidate(&[INT4, INT4, UNKNOWN], &[ints, date]),
        Some(0)
    );
    // Known inputs of two types give the unknown nothing to take.
    assert_eq!(
        select_candidate(&[INT4, INT8, UNKNOWN], &[ints, date]),
        None
    );
    // Two candidates fit the assumed type: still ambiguous.
    assert_eq!(
        select_candidate(&[INT4, INT4, UNKNOWN], &[ints, nums, date]),
        None
    );
}
