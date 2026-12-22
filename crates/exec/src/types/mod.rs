//! SQL types as Postgres 17 names them, and single values.

use std::fmt;

mod datum;
mod interval;
mod numeric;
pub use datum::{Datum, bpchar_trim, float8_cmp};
pub use interval::{Interval, TimeTz};
pub use numeric::Numeric;

/// `VARHDRSZ`: Postgres adds it to the declared length of `varchar(n)`,
/// `char(n)` and `numeric(p,s)` typmods.
const VARHDRSZ: i32 = 4;

/// A type's kind, without its modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum TypeKind {
    /// `boolean`.
    Bool,
    /// `smallint`.
    Int2,
    /// `integer`.
    Int4,
    /// `bigint`.
    Int8,
    /// `real`.
    Float4,
    /// `double precision`.
    Float8,
    /// `numeric`.
    Numeric,
    /// `text`.
    Text,
    /// `character varying`.
    Varchar,
    /// `character` (blank-padded).
    Bpchar,
    /// `bytea`.
    Bytea,
    /// `date`.
    Date,
    /// `time without time zone`.
    Time,
    /// `time with time zone`.
    TimeTz,
    /// `timestamp without time zone`.
    Timestamp,
    /// `timestamp with time zone`.
    TimestampTz,
    /// `interval`.
    Interval,
    /// `uuid`.
    Uuid,
    /// `json`.
    Json,
    /// `jsonb`.
    Jsonb,
    /// `oid`.
    Oid,
    /// `void`, what a function without a result returns: an empty string.
    Void,
}

impl TypeKind {
    /// Every kind, for tests and catalog listings.
    pub const ALL: [TypeKind; 22] = [
        TypeKind::Bool,
        TypeKind::Int2,
        TypeKind::Int4,
        TypeKind::Int8,
        TypeKind::Float4,
        TypeKind::Float8,
        TypeKind::Numeric,
        TypeKind::Text,
        TypeKind::Varchar,
        TypeKind::Bpchar,
        TypeKind::Bytea,
        TypeKind::Date,
        TypeKind::Time,
        TypeKind::TimeTz,
        TypeKind::Timestamp,
        TypeKind::TimestampTz,
        TypeKind::Interval,
        TypeKind::Uuid,
        TypeKind::Json,
        TypeKind::Jsonb,
        TypeKind::Oid,
        TypeKind::Void,
    ];

    /// The type's OID in Postgres 17's `pg_type`.
    pub fn oid(self) -> u32 {
        match self {
            TypeKind::Bool => 16,
            TypeKind::Bytea => 17,
            TypeKind::Int8 => 20,
            TypeKind::Int2 => 21,
            TypeKind::Int4 => 23,
            TypeKind::Text => 25,
            TypeKind::Oid => 26,
            TypeKind::Json => 114,
            TypeKind::Float4 => 700,
            TypeKind::Float8 => 701,
            TypeKind::Bpchar => 1042,
            TypeKind::Varchar => 1043,
            TypeKind::Date => 1082,
            TypeKind::Time => 1083,
            TypeKind::Timestamp => 1114,
            TypeKind::TimestampTz => 1184,
            TypeKind::Interval => 1186,
            TypeKind::TimeTz => 1266,
            TypeKind::Numeric => 1700,
            TypeKind::Void => 2278,
            TypeKind::Uuid => 2950,
            TypeKind::Jsonb => 3802,
        }
    }

    /// `pg_type.typlen`: the fixed width in bytes, or -1 for a varlena.
    pub fn typlen(self) -> i16 {
        match self {
            TypeKind::Bool => 1,
            TypeKind::Int2 => 2,
            TypeKind::Int4 | TypeKind::Float4 | TypeKind::Date | TypeKind::Oid | TypeKind::Void => {
                4
            }
            TypeKind::Int8
            | TypeKind::Float8
            | TypeKind::Time
            | TypeKind::Timestamp
            | TypeKind::TimestampTz => 8,
            TypeKind::TimeTz => 12,
            TypeKind::Interval | TypeKind::Uuid => 16,
            TypeKind::Numeric
            | TypeKind::Text
            | TypeKind::Varchar
            | TypeKind::Bpchar
            | TypeKind::Bytea
            | TypeKind::Json
            | TypeKind::Jsonb => -1,
        }
    }

    /// The name `format_type` prints without a modifier.
    pub fn name(self) -> &'static str {
        match self {
            TypeKind::Bool => "boolean",
            TypeKind::Int2 => "smallint",
            TypeKind::Int4 => "integer",
            TypeKind::Int8 => "bigint",
            TypeKind::Float4 => "real",
            TypeKind::Float8 => "double precision",
            TypeKind::Numeric => "numeric",
            TypeKind::Text => "text",
            TypeKind::Varchar => "character varying",
            TypeKind::Bpchar => "character",
            TypeKind::Bytea => "bytea",
            TypeKind::Date => "date",
            TypeKind::Time => "time without time zone",
            TypeKind::TimeTz => "time with time zone",
            TypeKind::Timestamp => "timestamp without time zone",
            TypeKind::TimestampTz => "timestamp with time zone",
            TypeKind::Interval => "interval",
            TypeKind::Uuid => "uuid",
            TypeKind::Json => "json",
            TypeKind::Jsonb => "jsonb",
            TypeKind::Oid => "oid",
            TypeKind::Void => "void",
        }
    }

    /// Whether values of this kind are executed by this crate today. A
    /// plan over any other kind fails to build with `0A000`.
    pub fn is_executed(self) -> bool {
        !matches!(self, TypeKind::Json | TypeKind::Jsonb)
    }

    /// Integer kinds: `smallint`, `integer`, `bigint`.
    pub fn is_integer(self) -> bool {
        matches!(self, TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8)
    }

    /// Kinds with arithmetic: the integers, floats and `numeric`.
    pub fn is_numeric(self) -> bool {
        self.is_integer()
            || matches!(
                self,
                TypeKind::Float4 | TypeKind::Float8 | TypeKind::Numeric
            )
    }

    /// The string kinds whose values are text: `text`, `varchar`, `char`.
    pub fn is_string(self) -> bool {
        matches!(self, TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar)
    }
}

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

    /// Whether this is `varchar(n)` or `char(n)`, where an assignment cast
    /// differs from `CAST`.
    pub fn has_length(self) -> bool {
        self.max_chars().is_some()
    }

    /// Whether two types hold the same values: equal kinds, any modifiers.
    pub fn same_kind(self, other: SqlType) -> bool {
        self.kind == other.kind
    }
}

impl fmt::Display for SqlType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.kind.name();
        if let Some(n) = self.max_chars() {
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
