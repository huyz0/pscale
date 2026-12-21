//! SQL types as Postgres 17 names them, and single values.

use std::cmp::Ordering;
use std::fmt;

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
}

impl TypeKind {
    /// Every kind, for tests and catalog listings.
    pub const ALL: [TypeKind; 20] = [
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
        TypeKind::Timestamp,
        TypeKind::TimestampTz,
        TypeKind::Interval,
        TypeKind::Uuid,
        TypeKind::Json,
        TypeKind::Jsonb,
        TypeKind::Oid,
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
            TypeKind::Numeric => 1700,
            TypeKind::Uuid => 2950,
            TypeKind::Jsonb => 3802,
        }
    }

    /// `pg_type.typlen`: the fixed width in bytes, or -1 for a varlena.
    pub fn typlen(self) -> i16 {
        match self {
            TypeKind::Bool => 1,
            TypeKind::Int2 => 2,
            TypeKind::Int4 | TypeKind::Float4 | TypeKind::Date | TypeKind::Oid => 4,
            TypeKind::Int8
            | TypeKind::Float8
            | TypeKind::Time
            | TypeKind::Timestamp
            | TypeKind::TimestampTz => 8,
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
            TypeKind::Timestamp => "timestamp without time zone",
            TypeKind::TimestampTz => "timestamp with time zone",
            TypeKind::Interval => "interval",
            TypeKind::Uuid => "uuid",
            TypeKind::Json => "json",
            TypeKind::Jsonb => "jsonb",
            TypeKind::Oid => "oid",
        }
    }

    /// Whether values of this kind are executed by this crate today. A
    /// plan over any other kind fails to build with `0A000`.
    pub fn is_executed(self) -> bool {
        matches!(
            self,
            TypeKind::Bool
                | TypeKind::Int2
                | TypeKind::Int4
                | TypeKind::Int8
                | TypeKind::Float8
                | TypeKind::Numeric
                | TypeKind::Text
                | TypeKind::Varchar
                | TypeKind::Date
                | TypeKind::Timestamp
        )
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
    /// `double precision`.
    pub const FLOAT8: SqlType = SqlType::of(TypeKind::Float8);
    /// `numeric` without precision or scale.
    pub const NUMERIC: SqlType = SqlType::of(TypeKind::Numeric);
    /// `text`.
    pub const TEXT: SqlType = SqlType::of(TypeKind::Text);
    /// `date`.
    pub const DATE: SqlType = SqlType::of(TypeKind::Date);
    /// `timestamp without time zone`.
    pub const TIMESTAMP: SqlType = SqlType::of(TypeKind::Timestamp);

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

    /// Whether two types hold the same values: equal kinds, any modifiers.
    pub fn same_kind(self, other: SqlType) -> bool {
        self.kind == other.kind
    }
}

impl fmt::Display for SqlType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.name())?;
        if let Some(n) = self.max_chars() {
            write!(f, "({n})")?;
        } else if let Some((p, s)) = self.precision_scale() {
            write!(f, "({p},{s})")?;
        }
        Ok(())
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

/// A `numeric` value: `mantissa × 10^-scale`, or a special value (see
/// [`Numeric::SPECIAL`]). Covers 38 digits; Postgres's own numeric reaches
/// 131,072 (OQ-53).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Numeric {
    /// The digits as an integer.
    pub mantissa: i128,
    /// Digits after the decimal point (`dscale`).
    pub scale: u16,
}

impl Numeric {
    /// The scale that marks a special value: `NaN` (mantissa 0),
    /// `Infinity` (1) or `-Infinity` (-1), which Postgres has since 14.
    pub const SPECIAL: u16 = u16::MAX;
    /// `'NaN'::numeric`.
    pub const NAN: Numeric = Numeric {
        mantissa: 0,
        scale: Numeric::SPECIAL,
    };
    /// `'Infinity'::numeric`.
    pub const INFINITY: Numeric = Numeric {
        mantissa: 1,
        scale: Numeric::SPECIAL,
    };
    /// `'-Infinity'::numeric`.
    pub const NEG_INFINITY: Numeric = Numeric {
        mantissa: -1,
        scale: Numeric::SPECIAL,
    };

    /// An integer value with scale 0.
    pub fn from_i64(v: i64) -> Numeric {
        Numeric {
            mantissa: i128::from(v),
            scale: 0,
        }
    }

    /// Whether this is `NaN` or an infinity.
    pub fn is_special(self) -> bool {
        self.scale == Numeric::SPECIAL
    }

    /// Whether this is `NaN`.
    pub fn is_nan(self) -> bool {
        self == Numeric::NAN
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_special() {
            return f.write_str(match self.mantissa {
                0 => "NaN",
                m if m > 0 => "Infinity",
                _ => "-Infinity",
            });
        }
        let digits = self.mantissa.unsigned_abs().to_string();
        let scale = usize::from(self.scale);
        if self.mantissa < 0 {
            f.write_str("-")?;
        }
        if scale == 0 {
            return f.write_str(&digits);
        }
        if digits.len() <= scale {
            f.write_str("0.")?;
            for _ in digits.len()..scale {
                f.write_str("0")?;
            }
            return f.write_str(&digits);
        }
        let (int, frac) = digits.split_at(digits.len() - scale);
        write!(f, "{int}.{frac}")
    }
}

/// An `interval`: Postgres keeps months, days and microseconds apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Interval {
    /// Months.
    pub months: i32,
    /// Days.
    pub days: i32,
    /// Microseconds.
    pub micros: i64,
}

/// One value of a SQL type, or null.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Datum {
    /// SQL null, of whatever type the context gives it.
    Null,
    /// `boolean`.
    Bool(bool),
    /// `smallint`.
    Int2(i16),
    /// `integer`.
    Int4(i32),
    /// `bigint`.
    Int8(i64),
    /// `real`.
    Float4(f32),
    /// `double precision`.
    Float8(f64),
    /// `numeric`.
    Numeric(Numeric),
    /// `text`, `varchar` or `char`.
    Text(Box<str>),
    /// `bytea`.
    Bytea(Box<[u8]>),
    /// `date`: days since 2000-01-01, as Postgres stores it.
    Date(i32),
    /// `time`: microseconds since midnight.
    Time(i64),
    /// `timestamp`: microseconds since 2000-01-01 00:00:00.
    Timestamp(i64),
    /// `timestamptz`: microseconds since 2000-01-01 00:00:00 UTC.
    TimestampTz(i64),
    /// `interval`.
    Interval(Interval),
    /// `uuid`.
    Uuid([u8; 16]),
}

impl Datum {
    /// Whether this is null.
    pub fn is_null(&self) -> bool {
        matches!(self, Datum::Null)
    }

    /// The kind this value belongs to, or `None` for null.
    pub fn kind(&self) -> Option<TypeKind> {
        Some(match self {
            Datum::Null => return None,
            Datum::Bool(_) => TypeKind::Bool,
            Datum::Int2(_) => TypeKind::Int2,
            Datum::Int4(_) => TypeKind::Int4,
            Datum::Int8(_) => TypeKind::Int8,
            Datum::Float4(_) => TypeKind::Float4,
            Datum::Float8(_) => TypeKind::Float8,
            Datum::Numeric(_) => TypeKind::Numeric,
            Datum::Text(_) => TypeKind::Text,
            Datum::Bytea(_) => TypeKind::Bytea,
            Datum::Date(_) => TypeKind::Date,
            Datum::Time(_) => TypeKind::Time,
            Datum::Timestamp(_) => TypeKind::Timestamp,
            Datum::TimestampTz(_) => TypeKind::TimestampTz,
            Datum::Interval(_) => TypeKind::Interval,
            Datum::Uuid(_) => TypeKind::Uuid,
        })
    }

    /// Whether this value can stand for a column of type `ty`: null fits
    /// any type, and a string fits every string kind.
    pub fn fits(&self, ty: SqlType) -> bool {
        match self.kind() {
            None => true,
            Some(TypeKind::Text) => {
                ty.kind.is_string() || ty.kind == TypeKind::Json || ty.kind == TypeKind::Jsonb
            }
            Some(k) => k == ty.kind,
        }
    }
}

/// Postgres's total order on `double precision` for sorting and grouping:
/// `NaN` equals itself and sorts above every other value, `-0 = 0`.
pub fn float8_cmp(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}
