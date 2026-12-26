//! SQL types as Postgres 17 names them, and single values.

use std::fmt;

pub mod array;
mod datum;
mod interval;
pub mod jsonb;
mod kind;
mod numeric;
pub(crate) mod packed;
pub mod record;
pub use datum::{Datum, bpchar_trim, float8_cmp};
pub use interval::{Interval, TimeTz};
pub use kind::{Elem, TypeKind};
pub use numeric::Numeric;

/// `VARHDRSZ`: Postgres adds it to the declared length of `varchar(n)`,
/// `char(n)` and `numeric(p,s)` typmods.
const VARHDRSZ: i32 = 4;

/// A SQL type: its kind and Postgres's type modifier (`atttypmod`), -1 when
/// none was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SqlType {
    /// The kind.
    pub kind: TypeKind,
    /// The modifier as Postgres stores it, or -1.
    pub typmod: i32,
}

impl SqlType {
    /// `boolean`.
    pub const BOOL: SqlType = SqlType::of(TypeKind::Bool);
    /// `smallint`.
    pub const INT2: SqlType = SqlType::of(TypeKind::Int2);
    /// `integer`.
    pub const INT4: SqlType = SqlType::of(TypeKind::Int4);
    /// `bigint`.
    pub const INT8: SqlType = SqlType::of(TypeKind::Int8);
    /// `real`.
    pub const FLOAT4: SqlType = SqlType::of(TypeKind::Float4);
    /// `double precision`.
    pub const FLOAT8: SqlType = SqlType::of(TypeKind::Float8);
    /// `numeric` without precision or scale.
    pub const NUMERIC: SqlType = SqlType::of(TypeKind::Numeric);
    /// `text`.
    pub const TEXT: SqlType = SqlType::of(TypeKind::Text);
    /// `character` of any length, what `char(n)` is without its `n`.
    pub const BPCHAR: SqlType = SqlType::of(TypeKind::Bpchar);
    /// `bytea`.
    pub const BYTEA: SqlType = SqlType::of(TypeKind::Bytea);
    /// `uuid`.
    pub const UUID: SqlType = SqlType::of(TypeKind::Uuid);
    /// `oid`.
    pub const OID: SqlType = SqlType::of(TypeKind::Oid);
    /// `json`.
    pub const JSON: SqlType = SqlType::of(TypeKind::Json);
    /// `jsonb`.
    pub const JSONB: SqlType = SqlType::of(TypeKind::Jsonb);
    /// `jsonpath`.
    pub const JSONPATH: SqlType = SqlType::of(TypeKind::JsonPath);
    /// `date`.
    pub const DATE: SqlType = SqlType::of(TypeKind::Date);
    /// `timestamp without time zone`.
    pub const TIMESTAMP: SqlType = SqlType::of(TypeKind::Timestamp);
    /// `timestamp with time zone`.
    pub const TIMESTAMPTZ: SqlType = SqlType::of(TypeKind::TimestampTz);
    /// `time without time zone`.
    pub const TIME: SqlType = SqlType::of(TypeKind::Time);
    /// `time with time zone`.
    pub const TIMETZ: SqlType = SqlType::of(TypeKind::TimeTz);
    /// `interval`.
    pub const INTERVAL: SqlType = SqlType::of(TypeKind::Interval);

    /// A kind with no modifier.
    pub const fn of(kind: TypeKind) -> SqlType {
        SqlType { kind, typmod: -1 }
    }

    /// `character varying(n)`.
    pub const fn varchar(n: i32) -> SqlType {
        SqlType {
            kind: TypeKind::Varchar,
            typmod: n + VARHDRSZ,
        }
    }

    /// `character(n)`.
    pub const fn bpchar(n: i32) -> SqlType {
        SqlType {
            kind: TypeKind::Bpchar,
            typmod: n + VARHDRSZ,
        }
    }

    /// `numeric(precision, scale)`.
    pub const fn numeric(precision: i32, scale: i32) -> SqlType {
        SqlType {
            kind: TypeKind::Numeric,
            typmod: ((precision << 16) | (scale & 0x7ff)) + VARHDRSZ,
        }
    }

    /// `timestamp(precision)`: fractional second digits kept, 0 to 6.
    pub const fn timestamp(precision: i32) -> SqlType {
        SqlType {
            kind: TypeKind::Timestamp,
            typmod: precision,
        }
    }

    /// The declared precision of a time or timestamp type.
    pub fn time_precision(self) -> Option<i32> {
        use TypeKind::{Time, TimeTz, Timestamp, TimestampTz};
        let timed = matches!(self.kind, Time | TimeTz | Timestamp | TimestampTz);
        (timed && self.typmod >= 0).then_some(self.typmod)
    }

    /// The OID of the type.
    pub fn oid(self) -> u32 {
        self.kind.oid()
    }

    /// The declared length of `varchar(n)` or `char(n)`.
    pub fn max_chars(self) -> Option<i32> {
        (self.kind.is_string() && self.typmod >= VARHDRSZ).then(|| self.typmod - VARHDRSZ)
    }

    /// The declared `(precision, scale)` of `numeric(p, s)`.
    pub fn precision_scale(self) -> Option<(i32, i32)> {
        if self.kind != TypeKind::Numeric || self.typmod < VARHDRSZ {
            return None;
        }
        let m = self.typmod - VARHDRSZ;
        // The scale is an 11-bit signed field since Postgres 15.
        let scale = ((m & 0x7ff) ^ 1024) - 1024;
        Some((m >> 16, scale))
    }

    /// The declared length of `bit(n)` or `bit varying(n)`.
    pub fn max_bits(self) -> Option<i32> {
        let bits = matches!(self.kind, TypeKind::Bit | TypeKind::Varbit);
        (bits && self.typmod > 0).then_some(self.typmod)
    }

    /// How long its values are, or are at most.
    fn length(self) -> Option<i32> {
        self.max_chars().or(self.max_bits()).or(self.dimensions())
    }

    /// The declared dimensions of `vector(n)`.
    pub fn dimensions(self) -> Option<i32> {
        (self.kind == TypeKind::Vector && self.typmod > 0).then_some(self.typmod)
    }

    /// Whether this is `varchar(n)`, `char(n)`, `bit(n)`, `bit varying(n)` or `vector(n)`,
    /// or an array of them, where an assignment cast differs from `CAST`.
    pub fn has_length(self) -> bool {
        let one = self.element().unwrap_or(self);
        one.length().is_some()
    }

    /// An array's element type: a modifier of the array is its elements'.
    pub fn element(self) -> Option<SqlType> {
        let kind = self.kind.element()?;
        Some(SqlType { kind, ..self })
    }

    /// Whether two types hold the same values: equal kinds, any modifiers.
    pub fn same_kind(self, other: SqlType) -> bool {
        self.kind == other.kind
    }
}

impl fmt::Display for SqlType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(element) = self.element() {
            return write!(f, "{element}[]");
        }
        let name = self.kind.name();
        if let Some(n) = self.length() {
            write!(f, "{name}({n})")
        } else if let Some((p, s)) = self.precision_scale() {
            write!(f, "{name}({p},{s})")
        } else if let Some(p) = self.time_precision() {
            // `format_type`: the precision goes before the zone words.
            let (base, zone) = name.split_once(' ').unwrap_or((name, ""));
            let sep = if zone.is_empty() { "" } else { " " };
            write!(f, "{base}({p}){sep}{zone}")
        } else if self.kind == TypeKind::Interval {
            write!(f, "{name}{}", interval::Fields(self.typmod))
        } else if *self == SqlType::BPCHAR {
            // `character` alone is read as `character(1)`.
            f.write_str("bpchar")
        } else if self.kind == TypeKind::Bit {
            // And `bit` alone as `bit(1)`.
            f.write_str("\"bit\"")
        } else {
            f.write_str(name)
        }
    }
}

/// A named, typed output column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The column name a describe reports.
    pub name: String,
    /// Its type.
    pub ty: SqlType,
    /// Whether it may hold null.
    pub nullable: bool,
}

impl Field {
    /// A field.
    pub fn new(name: impl Into<String>, ty: SqlType, nullable: bool) -> Field {
        Field {
            name: name.into(),
            ty,
            nullable,
        }
    }
}

/// The columns a plan node produces, in order.
pub type Schema = Vec<Field>;
