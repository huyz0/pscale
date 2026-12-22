//! Postgres types as OIDs and typmods, the facts about them binding needs, and their names.

use pscale_exec::types::TypeKind;

use crate::error::{SqlError, SqlResult, SqlState};
use crate::pgcat::{TypeRow, pg};

/// A Postgres type OID.
pub type Oid = u32;

/// `bool`.
pub const BOOL: Oid = 16;
/// `bytea`.
pub const BYTEA: Oid = 17;
/// `int8`.
pub const INT8: Oid = 20;
/// `int2`.
pub const INT2: Oid = 21;
/// `int4`.
pub const INT4: Oid = 23;
/// `text`.
pub const TEXT: Oid = 25;
/// `oid`.
pub const OID: Oid = 26;
/// `float4`.
pub const FLOAT4: Oid = 700;
/// `float8`.
pub const FLOAT8: Oid = 701;
/// `unknown`: an untyped string literal or parameter before resolution.
pub const UNKNOWN: Oid = 705;
/// `bpchar`, `character(n)`.
pub const BPCHAR: Oid = 1042;
/// `varchar`.
pub const VARCHAR: Oid = 1043;
/// `date`.
pub const DATE: Oid = 1082;
/// `timestamp`.
pub const TIMESTAMP: Oid = 1114;
/// `timestamptz`.
pub const TIMESTAMPTZ: Oid = 1184;
/// `time`.
pub const TIME: Oid = 1083;
/// `interval`.
pub const INTERVAL: Oid = 1186;
/// `timetz`.
pub const TIMETZ: Oid = 1266;
/// `numeric`.
pub const NUMERIC: Oid = 1700;
/// `uuid`.
pub const UUID: Oid = 2950;
/// `void`, what a function without a result returns.
pub const VOID: Oid = 2278;
/// The pseudo-type `any` (`count(any)`).
pub const ANY: Oid = 2276;

/// `VARHDRSZ`: Postgres stores character typmods as length + 4.
const VARHDRSZ: i32 = 4;

/// A type with its modifier, as Postgres reports both in a row description.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SqlType {
    /// The type OID.
    pub oid: Oid,
    /// The modifier, `-1` for none.
    pub typmod: i32,
}

impl SqlType {
    /// A type with no modifier.
    pub const fn new(oid: Oid) -> Self {
        SqlType { oid, typmod: -1 }
    }

    /// A type with a modifier.
    pub const fn with_typmod(oid: Oid, typmod: i32) -> Self {
        SqlType { oid, typmod }
    }

    /// `varchar(n)` or `bpchar(n)`: the declared length, if any.
    pub fn char_length(&self) -> Option<i32> {
        matches!(self.oid, VARCHAR | BPCHAR)
            .then_some(self.typmod - VARHDRSZ)
            .filter(|n| *n >= 0)
    }

    /// `numeric(p, s)`: precision and scale, if declared.
    pub fn numeric_precision_scale(&self) -> Option<(i32, i32)> {
        if self.oid != NUMERIC || self.typmod < VARHDRSZ {
            return None;
        }
        let m = self.typmod - VARHDRSZ;
        // The scale is stored in 11 bits, sign-extended (numeric.c, NUMERIC_TYPMOD_SCALE).
        Some(((m >> 16) & 0xffff, ((m & 0x7ff) ^ 1024) - 1024))
    }
}

/// Postgres's type categories (`pg_type.typcategory`).
pub fn category(oid: Oid) -> u8 {
    row(oid).map_or(b'X', |t| t.category)
}

/// Whether the type is preferred in its category (`pg_type.typispreferred`).
pub fn is_preferred(oid: Oid) -> bool {
    row(oid).is_some_and(|t| t.preferred)
}

/// Whether the type is one this crate supports.
pub fn is_supported(oid: Oid) -> bool {
    matches!(
        oid,
        BOOL | BYTEA
            | INT8
            | INT2
            | INT4
            | TEXT
            | OID
            | UUID
            | FLOAT4
            | FLOAT8
            | UNKNOWN
            | VOID
            | BPCHAR
            | VARCHAR
            | DATE
            | TIME
            | TIMETZ
            | INTERVAL
            | TIMESTAMP
            | TIMESTAMPTZ
            | NUMERIC
    ) || element_type(oid).is_some_and(is_supported)
}

/// The type of an array's elements; `None` if `oid` is not a true array type, as
/// `int2vector` is not.
pub fn element_type(oid: Oid) -> Option<Oid> {
    row(oid)
        .filter(|t| t.elem != 0 && t.category == b'A' && t.name.starts_with('_'))
        .map(|t| t.elem)
}

/// The type of arrays of a supported type.
pub fn array_type(oid: Oid) -> Option<Oid> {
    let kind = TypeKind::of_oid(oid)?;
    Some(kind.array()?.oid())
}

/// The type of arrays of `oid`, or Postgres's error.
pub fn array_type_or_error(oid: Oid) -> SqlResult<Oid> {
    array_type(oid).ok_or_else(|| {
        SqlError::new(
            SqlState::UNDEFINED_OBJECT,
            format!("could not find array type for data type {}", type_name(oid)),
        )
    })
}

/// `ty`, or the type of arrays of it if a type name has bounds: neither how many nor what they are
/// is kept.
pub fn bounded(ty: SqlResult<SqlType>, bounds: bool) -> SqlResult<SqlType> {
    if !bounds {
        return ty;
    }
    // A name that is not known is shown with its bounds.
    let shown = |mut e: SqlError| {
        if e.code == SqlState::UNDEFINED_OBJECT {
            e.message = e.message.replacen("\" does", "[]\" does", 1);
        } else if e.code == SqlState::SYNTAX_ERROR && e.message.ends_with('"') {
            e.message.insert_str(e.message.len() - 1, "[]");
        }
        e
    };
    array_of(ty.map_err(shown)?)
}

/// `LookupTypeName` of `ty[]`.
fn array_of(ty: SqlType) -> SqlResult<SqlType> {
    match array_type(ty.oid) {
        Some(oid) => Ok(SqlType { oid, ..ty }),
        None => {
            let name = row(ty.oid).map_or("???", |t| t.name);
            Err(SqlError::new(
                SqlState::UNDEFINED_OBJECT,
                format!("type \"{name}[]\" does not exist"),
            ))
        }
    }
}

/// Whether the type is polymorphic (`IsPolymorphicType`).
pub fn is_polymorphic(oid: Oid) -> bool {
    matches!(
        oid,
        2283 | 2277 | 2776 | 3500 | 3831 | 4537 | 5077 | 5078 | 5079 | 5080 | 4538
    )
}

pub(crate) fn row(oid: Oid) -> Option<&'static TypeRow> {
    pg().types.get(&oid)
}

/// The names of types that the grammar has words for.
pub(crate) fn sql_name(oid: Oid) -> Option<&'static str> {
    Some(match oid {
        BOOL => "boolean",
        INT2 => "smallint",
        INT4 => "integer",
        INT8 => "bigint",
        FLOAT4 => "real",
        FLOAT8 => "double precision",
        VARCHAR => "character varying",
        BPCHAR => "character",
        TIMESTAMP => "timestamp without time zone",
        TIMESTAMPTZ => "timestamp with time zone",
        TIME => "time without time zone",
        TIMETZ => "time with time zone",
        ANY => "\"any\"",
        _ => return None,
    })
}

/// `format_type_be`: the name Postgres prints in messages (no modifier).
pub fn type_name(oid: Oid) -> &'static str {
    if let Some(name) = sql_name(oid) {
        return name;
    }
    match pg().array_names.get(&oid) {
        Some(name) => name,
        None => row(oid).map_or("???", |t| t.name),
    }
}

/// `format_type_with_typemod`: the name with its modifier, as `\d` and casts print it.
pub fn type_name_with_typmod(ty: SqlType) -> String {
    if let Some(oid) = element_type(ty.oid) {
        return format!("{}[]", type_name_with_typmod(SqlType { oid, ..ty }));
    }
    if let Some(n) = ty.char_length() {
        let base = if ty.oid == VARCHAR {
            "character varying"
        } else {
            "character"
        };
        return format!("{base}({n})");
    }
    if let Some((p, s)) = ty.numeric_precision_scale() {
        return format!("numeric({p},{s})");
    }
    if matches!(ty.oid, TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ | INTERVAL)
        && let Ok(t) = crate::plan::lower::ty(ty)
    {
        return t.to_string();
    }
    if ty.oid == BPCHAR {
        // `bpchar` with no length is not `character`, which means `character(1)`.
        return "bpchar".to_string();
    }
    type_name(ty.oid).to_string()
}

/// Resolves a type name as the grammar leaves it (`pg_catalog.int4`, `varchar`, `text`) with
/// its integer modifiers, to a type and typmod, raising Postgres's errors. `char` with no
/// length is `character(1)`, as Postgres's grammar makes it.
pub fn resolve_type_name(
    schema: Option<&str>,
    name: &str,
    typmods: &[i32],
    bpchar_default_one: bool,
) -> SqlResult<SqlType> {
    if let Some(s) = schema
        && s != "pg_catalog"
    {
        return Err(if matches!(s, "public" | "information_schema") {
            SqlError::new(
                SqlState::UNDEFINED_OBJECT,
                format!("type \"{s}.{name}\" does not exist"),
            )
        } else {
            SqlError::new(
                SqlState::INVALID_SCHEMA_NAME,
                format!("schema \"{s}\" does not exist"),
            )
        });
    }
    // `TypeNameToString`.
    let written = || match schema {
        Some(s) => format!("{s}.{name}"),
        None => name.to_string(),
    };
    // Only pg_type names: the grammar spells the SQL keywords (`integer`, `char`, `real`) as
    // `pg_catalog.int4` and so on, so a quoted `"char"` is the one-byte type `char` and a
    // quoted `"integer"` names no type, as in Postgres.
    let oid = match name {
        "bool" => BOOL,
        "bytea" => BYTEA,
        "int8" => INT8,
        "int2" => INT2,
        "int4" => INT4,
        "text" => TEXT,
        "oid" => OID,
        "uuid" => UUID,
        "float4" => FLOAT4,
        "float8" => FLOAT8,
        "bpchar" => BPCHAR,
        "varchar" => VARCHAR,
        "date" => DATE,
        "timestamp" => TIMESTAMP,
        "timestamptz" => TIMESTAMPTZ,
        "time" => TIME,
        "timetz" => TIMETZ,
        "interval" => INTERVAL,
        "numeric" => NUMERIC,
        "void" => VOID,
        _ if let Some(oid) = pg().types_by_name.get(name) => {
            if element_type(*oid).is_some_and(is_supported) {
                let element = element_type(*oid).unwrap_or_default();
                let typmod = typmod_in(element, typmods, false, written)?;
                return Ok(SqlType::with_typmod(*oid, typmod));
            }
            return Err(SqlError::unsupported(&format!("type {name}")));
        }
        _ => {
            return Err(SqlError::new(
                SqlState::UNDEFINED_OBJECT,
                format!("type \"{}\" does not exist", written()),
            ));
        }
    };
    let typmod = typmod_in(oid, typmods, bpchar_default_one, written)?;
    Ok(SqlType::with_typmod(oid, typmod))
}

/// The types' `typmodin` functions.
fn typmod_in(
    oid: Oid,
    mods: &[i32],
    bpchar_default_one: bool,
    name: impl Fn() -> String,
) -> SqlResult<i32> {
    let bad = |m: String| Err(SqlError::new(SqlState::INVALID_PARAMETER_VALUE, m));
    match (oid, mods) {
        (BPCHAR, []) if bpchar_default_one => Ok(1 + VARHDRSZ),
        (_, []) => Ok(-1),
        (VARCHAR | BPCHAR, [n]) => {
            let t = if oid == VARCHAR { "varchar" } else { "char" };
            if *n < 1 {
                bad(format!("length for type {t} must be at least 1"))
            } else if *n > 10_485_760 {
                bad(format!("length for type {t} cannot exceed 10485760"))
            } else {
                Ok(n + VARHDRSZ)
            }
        }
        (NUMERIC, [p]) => numeric_typmod(*p, 0),
        (NUMERIC, [p, s]) => numeric_typmod(*p, *s),
        (TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ, [p]) => {
            if *p < 0 {
                let name = match oid {
                    TIME | TIMETZ => "TIME",
                    _ => "TIMESTAMP",
                };
                let zone = match oid {
                    TIME | TIMESTAMP => "",
                    _ => " WITH TIME ZONE",
                };
                bad(format!("{name}({p}){zone} precision must not be negative"))
            } else {
                Ok((*p).min(6))
            }
        }
        (TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ, _) => bad("invalid type modifier".to_string()),
        (INTERVAL, _) => interval_typmod(mods),
        (NUMERIC, _) => bad("invalid NUMERIC type modifier".to_string()),
        _ => Err(SqlError::new(
            SqlState::SYNTAX_ERROR,
            format!("type modifier is not allowed for type \"{}\"", name()),
        )),
    }
}

/// `intervaltypmodin`: the fields kept, then the digits of a second.
fn interval_typmod(mods: &[i32]) -> SqlResult<i32> {
    /// Every field, and every digit.
    const FULL: (i32, i32) = (0x7FFF, 0xFFFF);
    let bad = |m: String| Err(SqlError::new(SqlState::INVALID_PARAMETER_VALUE, m));
    // Runs of fields, such as `DAY TO MINUTE`, from the masks of `datetime.h`.
    const FIELDS: [i32; 6] = [1 << 2, 1 << 1, 1 << 3, 1 << 10, 1 << 11, 1 << 12];
    let known = |mask: i32| {
        let run = |(from, to): (usize, usize)| FIELDS[from..=to].iter().sum::<i32>() == mask;
        let mut runs = (0..2).flat_map(|from| (from..2).map(move |to| (from, to)));
        let mut times = (2..6).flat_map(|from| (from..6).map(move |to| (from, to)));
        mask == FULL.0 || runs.any(run) || times.any(run)
    };
    let (mask, precision) = match mods {
        [mask] => (*mask, FULL.1),
        [mask, p] => (*mask, *p),
        _ => return bad("invalid INTERVAL type modifier".to_string()),
    };
    if !known(mask) {
        return bad("invalid INTERVAL type modifier".to_string());
    }
    if precision < 0 {
        return bad(format!(
            "INTERVAL({precision}) precision must not be negative"
        ));
    }
    if (mask, precision) == FULL && mods.len() == 1 {
        return Ok(-1);
    }
    let precision = if mods.len() == 1 {
        precision
    } else {
        precision.min(6)
    };
    Ok((mask << 16) | precision)
}

fn numeric_typmod(p: i32, s: i32) -> SqlResult<i32> {
    if !(1..=1000).contains(&p) {
        return Err(SqlError::new(
            SqlState::INVALID_PARAMETER_VALUE,
            format!("NUMERIC precision {p} must be between 1 and 1000"),
        ));
    }
    if !(-1000..=1000).contains(&s) {
        return Err(SqlError::new(
            SqlState::INVALID_PARAMETER_VALUE,
            format!("NUMERIC scale {s} must be between -1000 and 1000"),
        ));
    }
    Ok(((p << 16) | (s & 0x7ff)) + VARHDRSZ)
}

#[cfg(test)]
mod tests {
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
        assert_eq!(type_name(ANY), "\"any\"");
    }

    #[test]
    fn bad_names_and_modifiers_fail_as_postgres() {
        let e = resolve_type_name(None, "nosuch", &[], true).unwrap_err();
        assert_eq!(e.code, SqlState::UNDEFINED_OBJECT);
        let e = resolve_type_name(Some("x"), "int4", &[], true).unwrap_err();
        assert_eq!(e.message, "schema \"x\" does not exist");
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
}
