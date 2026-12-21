//! Aggregates and their Postgres result types.

use super::Expr;
use super::typing::{expect_bool, mismatch};
use crate::error::{ExecError, Result, SqlState};
use crate::types::{Field, SqlType, TypeKind};

/// An aggregate function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AggFunc {
    /// `count(*)`.
    CountStar,
    /// `count(x)`: non-null values.
    Count,
    /// `sum(x)`.
    Sum,
    /// `avg(x)`.
    Avg,
    /// `min(x)`.
    Min,
    /// `max(x)`.
    Max,
    /// `bool_and(x)`.
    BoolAnd,
    /// `bool_or(x)`.
    BoolOr,
}

/// One aggregate in a `HashAggregate`.
#[derive(Clone, Debug, PartialEq)]
pub struct AggExpr {
    /// The function.
    pub func: AggFunc,
    /// Its argument; `None` only for `count(*)`.
    pub arg: Option<Expr>,
    /// `DISTINCT`: each distinct non-null value once per group.
    pub distinct: bool,
    /// `FILTER (WHERE ..)`: rows where it is not true are skipped.
    pub filter: Option<Expr>,
}

impl AggExpr {
    /// An aggregate with no `DISTINCT` or `FILTER`.
    pub fn new(func: AggFunc, arg: Option<Expr>) -> AggExpr {
        AggExpr {
            func,
            arg,
            distinct: false,
            filter: None,
        }
    }

    /// The result type as Postgres 17 gives it: `count` is `bigint`;
    /// `sum` of `smallint` or `integer` is `bigint`, of `bigint` `numeric`;
    /// `avg` of an integer is `numeric`, of a float `double precision`.
    pub fn ty(&self, input: &[Field]) -> Result<SqlType> {
        if let Some(f) = &self.filter {
            expect_bool(f.ty(input)?)?;
        }
        let arg = match (&self.func, &self.arg) {
            (AggFunc::CountStar, None) => return Ok(SqlType::INT8),
            (AggFunc::CountStar, Some(_)) | (_, None) => {
                return Err(mismatch(format!(
                    "{:?} takes exactly one argument",
                    self.func
                )));
            }
            (_, Some(a)) => a.ty(input)?,
        };
        use TypeKind::{Bool, Float4, Float8, Int2, Int4, Int8, Numeric};
        let t = match (self.func, arg.kind) {
            (AggFunc::Count, _) => Some(SqlType::INT8),
            (AggFunc::Sum, Int2 | Int4) => Some(SqlType::INT8),
            (AggFunc::Sum, Int8 | Numeric) | (AggFunc::Avg, Int2 | Int4 | Int8 | Numeric) => {
                Some(SqlType::NUMERIC)
            }
            (AggFunc::Sum, Float4) => Some(SqlType::of(Float4)),
            (AggFunc::Sum | AggFunc::Avg, Float8) | (AggFunc::Avg, Float4) => Some(SqlType::FLOAT8),
            (AggFunc::Min | AggFunc::Max, TypeKind::Varchar | TypeKind::Text) => {
                Some(SqlType::TEXT)
            }
            (AggFunc::Min | AggFunc::Max, k) if has_min_max(k) => Some(SqlType::of(k)),
            (AggFunc::BoolAnd | AggFunc::BoolOr, Bool) => Some(SqlType::BOOL),
            _ => None,
        };
        t.ok_or_else(|| {
            ExecError::new(
                SqlState::UndefinedFunction,
                format!("function {:?}({arg}) does not exist", self.func),
            )
        })
    }

    /// Whether the result may be null: every aggregate but `count` is null
    /// over no rows.
    pub fn nullable(&self) -> bool {
        !matches!(self.func, AggFunc::Count | AggFunc::CountStar)
    }
}

/// Kinds Postgres 17 has `min` and `max` for, besides the strings: not
/// `boolean`, `bytea`, `uuid`, `json` or `jsonb`.
fn has_min_max(k: TypeKind) -> bool {
    matches!(
        k,
        TypeKind::Int2
            | TypeKind::Int4
            | TypeKind::Int8
            | TypeKind::Float4
            | TypeKind::Float8
            | TypeKind::Numeric
            | TypeKind::Bpchar
            | TypeKind::Date
            | TypeKind::Time
            | TypeKind::Timestamp
            | TypeKind::TimestampTz
            | TypeKind::Interval
            | TypeKind::Oid
    )
}
