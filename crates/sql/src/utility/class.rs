//! The operator classes of a B-tree index's columns (`ResolveOpClass`). Text is compared by its
//! bytes, so an index of the `text_pattern_ops` family has the order of every other one.

use super::index::key_type;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{BPCHAR, CIDR, Oid, TEXT, VARCHAR, element_type, type_name};
use pscale_exec::types::TypeKind;

const ANYARRAY: Oid = 2277;
const RECORD: Oid = 2249;
const OID: Oid = 26;
const INET: Oid = 869;
const PG_NODE_TREE: Oid = 194;

/// Postgres's classes with the types they take.
const CLASSES: [(&str, Oid); 44] = [
    ("array_ops", 2277),
    ("bit_ops", 1560),
    ("bool_ops", 16),
    ("bpchar_ops", 1042),
    ("bpchar_pattern_ops", 1042),
    ("bytea_ops", 17),
    ("char_ops", 18),
    ("cidr_ops", 869),
    ("date_ops", 1082),
    ("enum_ops", 3500),
    ("float4_ops", 700),
    ("float8_ops", 701),
    ("inet_ops", 869),
    ("int2_ops", 21),
    ("int4_ops", 23),
    ("int8_ops", 20),
    ("interval_ops", 1186),
    ("jsonb_ops", 3802),
    ("macaddr8_ops", 774),
    ("macaddr_ops", 829),
    ("money_ops", 790),
    ("multirange_ops", 4537),
    ("name_ops", 19),
    ("numeric_ops", 1700),
    ("oid_ops", 26),
    ("oidvector_ops", 30),
    ("pg_lsn_ops", 3220),
    ("range_ops", 3831),
    ("record_image_ops", 2249),
    ("record_ops", 2249),
    ("text_ops", 25),
    ("text_pattern_ops", 25),
    ("tid_ops", 27),
    ("time_ops", 1083),
    ("timestamp_ops", 1114),
    ("timestamptz_ops", 1184),
    ("timetz_ops", 1266),
    ("tsquery_ops", 3615),
    ("tsvector_ops", 3614),
    ("uuid_ops", 2950),
    ("varbit_ops", 1562),
    ("varchar_ops", 25),
    ("varchar_pattern_ops", 25),
    ("xid8_ops", 5069),
];

/// The class called `name`.
pub fn btree_class(name: &str) -> Option<&'static str> {
    CLASSES.iter().find(|c| c.0 == name).map(|c| c.0)
}

/// Whether a class that takes `takes` gives a column of type `ty` the order it has here: `None` if it
/// does not take one at all.
fn takes(name: &str, takes: Oid, ty: Oid) -> Option<bool> {
    let kind = TypeKind::of_oid(ty);
    let is = |of: TypeKind| kind == Some(of);
    let same = match takes {
        ANYARRAY => element_type(ty).is_some() || is(TypeKind::Int2Vector),
        TEXT => matches!(ty, TEXT | VARCHAR),
        INET => ty == INET || ty == CIDR,
        OID => ty == OID || kind.is_some_and(TypeKind::is_reg),
        RECORD => name == "record_ops" && ty == RECORD,
        of => of == ty,
    };
    // `IsBinaryCoercible` by other casts, to an order that no index here has.
    let coerced = match takes {
        ANYARRAY => is(TypeKind::OidVector),
        TEXT => ty == PG_NODE_TREE,
        BPCHAR => matches!(ty, TEXT | VARCHAR),
        OID => is(TypeKind::Int4),
        1560 => ty == 1562,
        1562 => ty == 1560,
        _ => false,
    };
    (same || coerced).then_some(same)
}

/// The operator class, in parts as `given`, of a key of type `ty`: `None` if it is the type's own.
/// The schema it may be said to be in is there.
pub fn key_class(given: &[String], ty: Oid) -> SqlResult<Option<&'static str>> {
    let (schema, name) = match given {
        [] => return key_type(ty).map(|()| None),
        [name] => ("pg_catalog", name),
        [schema, name] => (&**schema, name),
        _ => return Err(SqlError::unsupported("a class name with its database")),
    };
    let found = CLASSES
        .iter()
        .find(|c| c.0 == name && schema == "pg_catalog");
    let Some(&(class, of)) = found else {
        let e = format!(
            "operator class \"{}\" does not exist for access method \"btree\"",
            given.join(".")
        );
        return Err(SqlError::new(SqlState::UNDEFINED_OBJECT, e));
    };
    match takes(class, of, ty) {
        Some(true) => {}
        Some(false) => {
            let what = format!("the operator class {class} over the type {}", type_name(ty));
            return Err(SqlError::unsupported(&what));
        }
        None => {
            let e = format!(
                "operator class \"{}\" does not accept data type {}",
                given.join("."),
                type_name(ty)
            );
            return Err(SqlError::new(SqlState::DATATYPE_MISMATCH, e));
        }
    }
    key_type(ty)?;
    let own = !matches!(
        class,
        "bpchar_pattern_ops"
            | "cidr_ops"
            | "text_pattern_ops"
            | "varchar_ops"
            | "varchar_pattern_ops"
    );
    Ok((!own).then_some(class))
}

/// The schema that the class `given` is said to be in, if it is, with the error if there is none.
pub fn class_schema(given: &[String]) -> Option<(&str, SqlError)> {
    let [schema, _] = given else {
        return None;
    };
    let e = format!("schema \"{schema}\" does not exist");
    Some((schema, SqlError::new(SqlState::INVALID_SCHEMA_NAME, e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(given: &[&str], ty: Oid) -> Result<Option<&'static str>, String> {
        let given: Vec<String> = given.iter().map(|p| (*p).to_string()).collect();
        key_class(&given, ty).map_err(|e| e.message)
    }

    #[test]
    fn a_class_is_kept_unless_it_is_the_type_s_own() {
        assert_eq!(class(&["text_ops"], VARCHAR), Ok(None));
        assert_eq!(class(&["varchar_ops"], VARCHAR), Ok(Some("varchar_ops")));
        assert_eq!(
            class(&["pg_catalog", "cidr_ops"], CIDR),
            Ok(Some("cidr_ops"))
        );
        assert_eq!(class(&["int4_ops"], 23), Ok(None));
        for (given, ty) in [
            (&["record_image_ops"][..], RECORD),
            (&["d", "pg_catalog", "text_ops"], TEXT),
            (&["s", "text_ops"], TEXT),
            (&["int4_ops"], TEXT),
            (&["varbit_ops"], 1560),
            (&["bit_ops"], 1562),
        ] {
            assert!(class(given, ty).is_err(), "{given:?}");
        }
    }
}
