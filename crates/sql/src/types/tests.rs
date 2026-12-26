use super::*;

#[test]
fn typmods_round_trip() {
    let v = resolve_type_name(None, "varchar", &[10], true).unwrap();
    assert_eq!((v.typmod, v.char_length()), (14, Some(10)));
    assert_eq!(type_name_with_typmod(v), "character varying(10)");
    let c = resolve_type_name(None, "bpchar", &[], true).unwrap();
    assert_eq!(type_name_with_typmod(c), "character(1)");
    let c = resolve_type_name(None, "bpchar", &[], false).unwrap();
    assert_eq!(c.typmod, -1);
    let n = resolve_type_name(None, "numeric", &[10, 2], true).unwrap();
    assert_eq!(n.numeric_precision_scale(), Some((10, 2)));
    assert_eq!(type_name_with_typmod(n), "numeric(10,2)");
    let n = resolve_type_name(None, "numeric", &[5, -2], true).unwrap();
    assert_eq!(n.numeric_precision_scale(), Some((5, -2)));
    let t = resolve_type_name(None, "timestamptz", &[9], true).unwrap();
    assert_eq!(type_name_with_typmod(t), "timestamp(6) with time zone");
    let t = resolve_type_name(None, "timestamp", &[], true).unwrap();
    assert_eq!(type_name_with_typmod(t), "timestamp without time zone");
    let i = resolve_type_name(None, "int4", &[], true).unwrap();
    assert_eq!(type_name_with_typmod(i), "integer");
    let v = resolve_type_name(None, "vector", &[3], true).unwrap();
    assert_eq!(type_name_with_typmod(v), "vector(3)");
    let v = resolve_type_name(None, "vector", &[], true).unwrap();
    assert_eq!(type_name_with_typmod(v), "vector");
    assert_eq!(type_name(ANY), "\"any\"");
}

#[test]
fn bad_names_and_modifiers_fail_as_postgres() {
    let e = resolve_type_name(None, "nosuch", &[], true).unwrap_err();
    assert_eq!(e.code, SqlState::UNDEFINED_OBJECT);
    let e = resolve_type_name(Some("x"), "int4", &[], true).unwrap_err();
    assert_eq!(e.message, "type \"x.int4\" does not exist");
    assert!(resolve_type_name(Some("x"), "vector", &[], true).is_ok());
    let e = resolve_type_name(Some("public"), "int4", &[], true).unwrap_err();
    assert_eq!(e.message, "type \"public.int4\" does not exist");
    let e = resolve_type_name(None, "varchar", &[0], true).unwrap_err();
    assert_eq!(e.message, "length for type varchar must be at least 1");
    let e = resolve_type_name(None, "numeric", &[0], true).unwrap_err();
    assert_eq!(e.message, "NUMERIC precision 0 must be between 1 and 1000");
    let e = resolve_type_name(None, "int4", &[3], true).unwrap_err();
    assert_eq!(e.code, SqlState::SYNTAX_ERROR);
    let ok = |n, m: &[i32]| resolve_type_name(None, n, m, true).map(|t| t.typmod);
    assert_eq!(ok("varchar", &[10_485_760]), Ok(10_485_760 + VARHDRSZ));
    let e = ok("varchar", &[10_485_761]).unwrap_err();
    assert_eq!(e.message, "length for type varchar cannot exceed 10485760");
    assert_eq!(ok("timestamp", &[0]), Ok(0));
    assert_eq!(ok("timestamptz", &[9]), Ok(6));
    let e = ok("timestamptz", &[-1]).unwrap_err();
    assert_eq!(
        e.message,
        "TIMESTAMP(-1) WITH TIME ZONE precision must not be negative"
    );
    let e = ok("timestamp", &[-1]).unwrap_err();
    assert_eq!(e.message, "TIMESTAMP(-1) precision must not be negative");
    let e = ok("numeric", &[1, 2, 3]).unwrap_err();
    assert_eq!(e.message, "invalid NUMERIC type modifier");
}

#[test]
fn categories_come_from_pg_type() {
    assert_eq!(category(INT4), b'N');
    assert!(is_preferred(FLOAT8) && !is_preferred(INT4));
    assert_eq!(category(9999), b'X');
    assert_eq!(type_name(INT4), "integer");
    assert_eq!(type_name(NUMERIC), "numeric");
}
