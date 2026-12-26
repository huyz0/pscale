//! Types, expression typing and plan schemas against Postgres 17.

mod agg;
mod agg_edges;
mod append;
mod batch;
mod batches;
mod beside;
mod broad;
mod clock;
mod common;
mod each;
mod expand;
mod expr;
mod fields;
mod fields_read;
mod first;
mod join;
mod join_few;
mod join_full;
mod join_gate;
mod join_left;
mod late;
mod lock;
mod matching;
mod nearest;
mod not_in;
mod numeric;
mod ops;
mod part;
mod plan;
mod plan_init;
mod plan_sql;
mod query;
mod ranked;
mod row;
mod row_damaged;
mod row_prefix;
mod row_together;
mod run;
mod scalar;
mod scan;
mod shapes;
mod sort;
mod unsupported;
mod watch;

use crate::types::{Numeric, SqlType, TypeKind, float8_cmp};
use std::cmp::Ordering;

/// `SELECT typname, oid, typlen FROM pg_type` on Postgres 17, for every kind.
#[test]
fn oids_and_lengths_match_pg_type() {
    let pg: [(TypeKind, u32, i16); 54] = [
        (TypeKind::Bool, 16, 1),
        (TypeKind::Int2, 21, 2),
        (TypeKind::Int4, 23, 4),
        (TypeKind::Int8, 20, 8),
        (TypeKind::Float4, 700, 4),
        (TypeKind::Float8, 701, 8),
        (TypeKind::Numeric, 1700, -1),
        (TypeKind::Text, 25, -1),
        (TypeKind::Varchar, 1043, -1),
        (TypeKind::Bpchar, 1042, -1),
        (TypeKind::Bytea, 17, -1),
        (TypeKind::Date, 1082, 4),
        (TypeKind::Time, 1083, 8),
        (TypeKind::TimeTz, 1266, 12),
        (TypeKind::Timestamp, 1114, 8),
        (TypeKind::TimestampTz, 1184, 8),
        (TypeKind::Interval, 1186, 16),
        (TypeKind::Uuid, 2950, 16),
        (TypeKind::Json, 114, -1),
        (TypeKind::Jsonb, 3802, -1),
        (TypeKind::JsonPath, 4072, -1),
        (TypeKind::Oid, 26, 4),
        (TypeKind::Inet, 869, -1),
        (TypeKind::Cidr, 650, -1),
        (TypeKind::Macaddr, 829, 6),
        (TypeKind::Macaddr8, 774, 8),
        (TypeKind::Bit, 1560, -1),
        (TypeKind::Varbit, 1562, -1),
        (TypeKind::Money, 790, 8),
        (TypeKind::Name, 19, 64),
        (TypeKind::Char, 18, 1),
        (TypeKind::Regproc, 24, 4),
        (TypeKind::Regprocedure, 2202, 4),
        (TypeKind::Regoper, 2203, 4),
        (TypeKind::Regoperator, 2204, 4),
        (TypeKind::Regclass, 2205, 4),
        (TypeKind::Regtype, 2206, 4),
        (TypeKind::Regrole, 4096, 4),
        (TypeKind::Regnamespace, 4089, 4),
        (TypeKind::Regcollation, 4191, 4),
        (TypeKind::Regconfig, 3734, 4),
        (TypeKind::Regdictionary, 3769, 4),
        (TypeKind::Xid, 28, 4),
        (TypeKind::Cid, 29, 4),
        (TypeKind::Int2Vector, 22, -1),
        (TypeKind::OidVector, 30, -1),
        (TypeKind::PgNodeTree, 194, -1),
        (TypeKind::AclItem, 1033, 16),
        // Not in Postgres: under an OID that it gives to nobody (OQ-82).
        (TypeKind::Vector, 9000, -1),
        (TypeKind::Tsvector, 3614, -1),
        (TypeKind::Tsquery, 3615, -1),
        (TypeKind::Bm25Query, 9002, -1),
        (TypeKind::Record, 2249, -1),
        (TypeKind::Void, 2278, 4),
    ];
    for (kind, oid, len) in pg {
        assert_eq!((kind.oid(), kind.typlen()), (oid, len), "{kind:?}");
    }
    assert_eq!(TypeKind::ALL.map(|k| k.oid()), pg.map(|p| p.1));
}

/// `atttypmod` of `varchar(10)`, `char(3)`, `numeric(10,2)` and `numeric(5,-2)`.
#[test]
fn typmods_match_postgres() {
    assert_eq!(SqlType::varchar(10).typmod, 14);
    assert_eq!(SqlType::bpchar(3).typmod, 7);
    assert_eq!(SqlType::numeric(10, 2).typmod, 655_366);
    assert_eq!(SqlType::numeric(10, 2).precision_scale(), Some((10, 2)));
    assert_eq!(SqlType::numeric(5, -2).precision_scale(), Some((5, -2)));
    assert_eq!(SqlType::varchar(10).max_chars(), Some(10));
    assert_eq!(SqlType::TEXT.max_chars(), None);
    assert_eq!(SqlType::NUMERIC.precision_scale(), None);
    assert_eq!(SqlType::INT4.precision_scale(), None);
    assert_eq!(SqlType::varchar(10).to_string(), "character varying(10)");
    assert_eq!(SqlType::numeric(10, 2).to_string(), "numeric(10,2)");
    assert_eq!(
        SqlType::timestamp(2).to_string(),
        "timestamp(2) without time zone"
    );
    assert_eq!(SqlType::INT8.to_string(), "bigint");
}

#[test]
fn numeric_prints_as_postgres() {
    let n = |mantissa, scale| Numeric { mantissa, scale }.to_string();
    assert_eq!(n(25, 1), "2.5");
    assert_eq!(n(-25, 1), "-2.5");
    assert_eq!(n(5, 3), "0.005");
    assert_eq!(n(-5, 3), "-0.005");
    assert_eq!(n(0, 2), "0.00");
    assert_eq!(n(123, 0), "123");
    assert_eq!(n(25_000_000_000_000_000, 16), "2.5000000000000000");
    assert_eq!(Numeric::from_i64(-7).to_string(), "-7");
}

/// Postgres's `float8_cmp_internal`: NaN equals NaN and is above +Infinity; -0 = 0.
#[test]
fn float_order_is_postgres_order() {
    assert_eq!(float8_cmp(f64::NAN, f64::NAN), Ordering::Equal);
    assert_eq!(float8_cmp(f64::NAN, f64::INFINITY), Ordering::Greater);
    assert_eq!(float8_cmp(f64::INFINITY, f64::NAN), Ordering::Less);
    assert_eq!(float8_cmp(-0.0, 0.0), Ordering::Equal);
    assert_eq!(float8_cmp(1.0, 2.0), Ordering::Less);
}

/// The SQLSTATEs Postgres 17's `errcodes.txt` assigns.
#[test]
fn sqlstates_are_postgres_codes() {
    use crate::error::{ExecError, SqlState};
    let codes = [
        (SqlState::FeatureNotSupported, "0A000"),
        (SqlState::CardinalityViolation, "21000"),
        (SqlState::NumericValueOutOfRange, "22003"),
        (SqlState::DivisionByZero, "22012"),
        (SqlState::InvalidTextRepresentation, "22P02"),
        (SqlState::InvalidDatetimeFormat, "22007"),
        (SqlState::SubstringError, "22011"),
        (SqlState::InvalidArgumentForPowerFunction, "2201F"),
        (SqlState::InvalidEscapeSequence, "22025"),
        (SqlState::StringDataLengthMismatch, "22026"),
        (SqlState::StringDataRightTruncation, "22001"),
        (SqlState::DatetimeFieldOverflow, "22008"),
        (SqlState::InvalidRowCountInLimitClause, "2201W"),
        (SqlState::InvalidRowCountInResultOffsetClause, "2201X"),
        (SqlState::SyntaxError, "42601"),
        (SqlState::DatatypeMismatch, "42804"),
        (SqlState::UndefinedFunction, "42883"),
        (SqlState::UndefinedColumn, "42703"),
        (SqlState::UndefinedTable, "42P01"),
        (SqlState::UndefinedParameter, "42P02"),
        (SqlState::OutOfMemory, "53200"),
        (SqlState::DataCorrupted, "XX001"),
        (SqlState::InternalError, "XX000"),
        (SqlState::IntervalFieldOverflow, "22015"),
    ];
    for (state, code) in codes {
        assert_eq!(state.code(), code);
    }
    let e = ExecError::unsupported("window functions");
    assert_eq!(
        e.to_string(),
        "0A000: window functions is not supported yet"
    );
}

/// `format_type(oid, null)` on Postgres 17.
#[test]
fn type_names_are_format_type_names() {
    let names: Vec<&str> = TypeKind::ALL.iter().map(|k| k.name()).collect();
    assert_eq!(
        names,
        [
            "boolean",
            "smallint",
            "integer",
            "bigint",
            "real",
            "double precision",
            "numeric",
            "text",
            "character varying",
            "character",
            "bytea",
            "date",
            "time without time zone",
            "time with time zone",
            "timestamp without time zone",
            "timestamp with time zone",
            "interval",
            "uuid",
            "json",
            "jsonb",
            "jsonpath",
            "oid",
            "inet",
            "cidr",
            "macaddr",
            "macaddr8",
            "bit",
            "bit varying",
            "money",
            "name",
            "\"char\"",
            "regproc",
            "regprocedure",
            "regoper",
            "regoperator",
            "regclass",
            "regtype",
            "regrole",
            "regnamespace",
            "regcollation",
            "regconfig",
            "regdictionary",
            "xid",
            "cid",
            "int2vector",
            "oidvector",
            "pg_node_tree",
            "aclitem",
            "vector",
            "tsvector",
            "tsquery",
            "bm25query",
            "record",
            "void",
        ]
    );
    assert!(TypeKind::Int2.is_integer() && !TypeKind::Float8.is_integer());
    assert!(TypeKind::Numeric.is_numeric() && !TypeKind::Text.is_numeric());
    assert!(TypeKind::Bpchar.is_string() && !TypeKind::Bytea.is_string());
    assert_eq!(SqlType::bpchar(3).to_string(), "character(3)");
}

/// Each value reports its kind, and fits the column types Postgres would store it in.
#[test]
fn datums_know_their_kind() {
    use crate::types::{Datum, Interval, TimeTz};
    let all = [
        Datum::Bool(true),
        Datum::Int2(1),
        Datum::Int4(1),
        Datum::Int8(1),
        Datum::Float4(1.0),
        Datum::Float8(1.0),
        Datum::Numeric(Numeric::from_i64(1)),
        Datum::Text("a".into()),
        Datum::Bytea(Box::new([1])),
        Datum::Date(1),
        Datum::Time(1),
        Datum::Timestamp(1),
        Datum::TimestampTz(1),
        Datum::Interval(Interval {
            months: 1,
            days: 2,
            micros: 3,
        }),
        Datum::TimeTz(TimeTz { micros: 1, zone: 2 }),
        Datum::Uuid([0; 16]),
        Datum::Json("1".into()),
        Datum::Jsonb(Box::new([])),
        Datum::Word(TypeKind::Macaddr, 1),
        Datum::Word(TypeKind::Macaddr8, 1),
        Datum::Word(TypeKind::Money, 1),
        Datum::Word(TypeKind::Char, 65),
        Datum::Packed(TypeKind::Inet, [2, 1, 2, 3, 4, 32].into()),
        Datum::Packed(TypeKind::Cidr, [2, 1, 2, 3, 4, 32].into()),
        Datum::Packed(TypeKind::Bit, [128, 7].into()),
        Datum::Packed(TypeKind::Varbit, [0].into()),
    ];
    for d in &all {
        let k = d.kind().unwrap();
        assert!(d.fits(SqlType::of(k)) && !d.is_null());
    }
    assert_eq!(Datum::Null.kind(), None);
    assert!(Datum::Null.fits(SqlType::INT4) && Datum::Null.is_null());
    assert!(Datum::Text("x".into()).fits(SqlType::varchar(3)));
    assert!(!Datum::Text("{}".into()).fits(SqlType::JSONB));
    assert!(!Datum::Text("1".into()).fits(SqlType::INT4));
    assert!(!Datum::Int4(1).fits(SqlType::INT8));
}
