//! Aggregates and their Postgres result types.

use super::Expr;
use super::typing::{expect_bool, mismatch};
use crate::error::{ExecError, Result, SqlState};
use crate::plan::SortKey;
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
    /// `bit_and(x)`.
    BitAnd,
    /// `bit_or(x)`.
    BitOr,
    /// `bit_xor(x)`.
    BitXor,
    /// `any_value(x)`: the first that is not null.
    AnyValue,
    /// `var_pop(x)`.
    VarPop,
    /// `var_samp(x)` and `variance(x)`.
    VarSamp,
    /// `stddev_pop(x)`.
    StddevPop,
    /// `stddev_samp(x)` and `stddev(x)`.
    StddevSamp,
    /// `array_agg(x)`: every value, null or not.
    ArrayAgg,
    /// `string_agg(x, delimiter)`.
    StringAgg,
    /// A function of the pairs `(y, x)` in which neither is null.
    Regr(Regr),
    /// `json_agg(x)`, `json_object_agg(key, value)` and their kin.
    Json(JsonAgg),
    /// A function of a group's values in order, or of a row's place among them.
    Ordered(Ordered),
}

/// An aggregate over an ordered set, written `f(direct) WITHIN GROUP (ORDER BY ..)`. Its
/// `order` has the keys, of which the first is `arg` too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ordered {
    /// `mode()`: the value there most often, the first of those in order.
    Mode,
    /// `percentile_disc(p)`: the first value with at least that part up to it.
    Disc,
    /// `percentile_disc(p[])`: one for each.
    DiscEach,
    /// `percentile_cont(p)`: a value between two.
    Cont,
    /// `percentile_cont(p[])`: one for each.
    ContEach,
    /// `rank(..)`: the place of a row with the direct arguments for keys.
    Rank,
    /// `dense_rank(..)`: the same, where equal rows are one.
    DenseRank,
    /// `percent_rank(..)`: the part of the rows before it.
    PercentRank,
    /// `cume_dist(..)`: the part of the rows up to it, itself with them.
    CumeDist,
}

impl Ordered {
    /// Whether it is of a row that is not there.
    pub fn is_rank(self) -> bool {
        use Ordered::{CumeDist, DenseRank, PercentRank, Rank};
        matches!(self, Rank | DenseRank | PercentRank | CumeDist)
    }

    /// The result's type for a first key of kind `k`.
    fn ty(self, k: TypeKind) -> Option<SqlType> {
        let between = matches!(k, TypeKind::Float8 | TypeKind::Interval);
        match self {
            Ordered::Mode | Ordered::Disc => Some(SqlType::of(k)),
            Ordered::DiscEach => k.array().map(SqlType::of),
            Ordered::Cont if between => Some(SqlType::of(k)),
            Ordered::ContEach if between => k.array().map(SqlType::of),
            Ordered::Cont | Ordered::ContEach => None,
            Ordered::Rank | Ordered::DenseRank => Some(SqlType::INT8),
            Ordered::PercentRank | Ordered::CumeDist => Some(SqlType::FLOAT8),
        }
    }

    /// The one that takes an array of percentiles, for one that takes one.
    pub fn each(self) -> Ordered {
        match self {
            Ordered::Disc => Ordered::DiscEach,
            Ordered::Cont => Ordered::ContEach,
            other => other,
        }
    }
}

/// Which of the aggregates that make a `json` or a `jsonb` one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JsonAgg {
    /// It makes a `jsonb`.
    pub binary: bool,
    /// It makes an object of keys and values, not an array.
    pub object: bool,
    /// Null values are left out.
    pub strict: bool,
    /// A key that is there twice is an error.
    pub unique: bool,
}

const fn json(binary: bool, object: bool, strict: bool, unique: bool) -> AggFunc {
    AggFunc::Json(JsonAgg {
        binary,
        object,
        strict,
        unique,
    })
}

/// A regression function: `f(y, x)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Regr {
    /// `regr_count`.
    Count,
    /// `regr_avgx`.
    AvgX,
    /// `regr_avgy`.
    AvgY,
    /// `regr_sxx`.
    Sxx,
    /// `regr_syy`.
    Syy,
    /// `regr_sxy`.
    Sxy,
    /// `regr_slope`.
    Slope,
    /// `regr_intercept`.
    Intercept,
    /// `regr_r2`.
    R2,
    /// `corr`.
    Corr,
    /// `covar_pop`.
    CovarPop,
    /// `covar_samp`.
    CovarSamp,
}

impl Regr {
    /// All of them.
    pub const ALL: [Regr; 12] = [
        Regr::Count,
        Regr::AvgX,
        Regr::AvgY,
        Regr::Sxx,
        Regr::Syy,
        Regr::Sxy,
        Regr::Slope,
        Regr::Intercept,
        Regr::R2,
        Regr::Corr,
        Regr::CovarPop,
        Regr::CovarSamp,
    ];
}

/// Every aggregate's names in `pg_proc`; an aggregate's first is what it is
/// printed as.
const NAMES: &[(&str, AggFunc)] = &[
    ("count", AggFunc::Count),
    ("sum", AggFunc::Sum),
    ("avg", AggFunc::Avg),
    ("min", AggFunc::Min),
    ("max", AggFunc::Max),
    ("bool_and", AggFunc::BoolAnd),
    ("every", AggFunc::BoolAnd),
    ("bool_or", AggFunc::BoolOr),
    ("bit_and", AggFunc::BitAnd),
    ("bit_or", AggFunc::BitOr),
    ("bit_xor", AggFunc::BitXor),
    ("any_value", AggFunc::AnyValue),
    ("array_agg", AggFunc::ArrayAgg),
    ("string_agg", AggFunc::StringAgg),
    ("var_pop", AggFunc::VarPop),
    ("var_samp", AggFunc::VarSamp),
    ("variance", AggFunc::VarSamp),
    ("stddev_pop", AggFunc::StddevPop),
    ("stddev_samp", AggFunc::StddevSamp),
    ("stddev", AggFunc::StddevSamp),
    ("regr_count", AggFunc::Regr(Regr::Count)),
    ("regr_avgx", AggFunc::Regr(Regr::AvgX)),
    ("regr_avgy", AggFunc::Regr(Regr::AvgY)),
    ("regr_sxx", AggFunc::Regr(Regr::Sxx)),
    ("regr_syy", AggFunc::Regr(Regr::Syy)),
    ("regr_sxy", AggFunc::Regr(Regr::Sxy)),
    ("regr_slope", AggFunc::Regr(Regr::Slope)),
    ("regr_intercept", AggFunc::Regr(Regr::Intercept)),
    ("regr_r2", AggFunc::Regr(Regr::R2)),
    ("corr", AggFunc::Regr(Regr::Corr)),
    ("covar_pop", AggFunc::Regr(Regr::CovarPop)),
    ("covar_samp", AggFunc::Regr(Regr::CovarSamp)),
    ("json_agg", json(false, false, false, false)),
    ("json_agg_strict", json(false, false, true, false)),
    ("json_object_agg", json(false, true, false, false)),
    ("json_object_agg_strict", json(false, true, true, false)),
    ("json_object_agg_unique", json(false, true, false, true)),
    (
        "json_object_agg_unique_strict",
        json(false, true, true, true),
    ),
    ("jsonb_agg", json(true, false, false, false)),
    ("jsonb_agg_strict", json(true, false, true, false)),
    ("jsonb_object_agg", json(true, true, false, false)),
    ("jsonb_object_agg_strict", json(true, true, true, false)),
    ("jsonb_object_agg_unique", json(true, true, false, true)),
    (
        "jsonb_object_agg_unique_strict",
        json(true, true, true, true),
    ),
    ("mode", AggFunc::Ordered(Ordered::Mode)),
    ("percentile_disc", AggFunc::Ordered(Ordered::Disc)),
    ("percentile_disc", AggFunc::Ordered(Ordered::DiscEach)),
    ("percentile_cont", AggFunc::Ordered(Ordered::Cont)),
    ("percentile_cont", AggFunc::Ordered(Ordered::ContEach)),
    ("rank", AggFunc::Ordered(Ordered::Rank)),
    ("dense_rank", AggFunc::Ordered(Ordered::DenseRank)),
    ("percent_rank", AggFunc::Ordered(Ordered::PercentRank)),
    ("cume_dist", AggFunc::Ordered(Ordered::CumeDist)),
];

impl AggFunc {
    /// The aggregate of this name, over arguments.
    pub fn named(name: &str) -> Option<AggFunc> {
        NAMES.iter().find(|(n, _)| *n == name).map(|(_, f)| *f)
    }

    /// Its SQL name.
    pub fn name(self) -> &'static str {
        let named = NAMES.iter().find(|(_, f)| *f == self);
        // `count(*)` is the one without arguments.
        named.map_or("count", |(n, _)| n)
    }
}

/// One aggregate in a `HashAggregate`.
#[derive(Clone, Debug, PartialEq)]
pub struct AggExpr {
    /// The function.
    pub func: AggFunc,
    /// Its argument; `None` only for `count(*)`.
    pub arg: Option<Expr>,
    /// Its second argument, for a function of two.
    pub second: Option<Expr>,
    /// `DISTINCT`: each distinct value once per group.
    pub distinct: bool,
    /// `ORDER BY`: the order in which a group's values are taken.
    pub order: Vec<SortKey>,
    /// `FILTER (WHERE ..)`: rows where it is not true are skipped.
    pub filter: Option<Expr>,
    /// The direct arguments of one over an ordered set. They read the group's keys, not the
    /// input's columns.
    pub direct: Vec<Expr>,
}

impl AggExpr {
    /// An aggregate with no `DISTINCT` or `FILTER`.
    pub fn new(func: AggFunc, arg: Option<Expr>) -> AggExpr {
        AggExpr {
            func,
            arg,
            second: None,
            distinct: false,
            order: Vec::new(),
            filter: None,
            direct: Vec::new(),
        }
    }

    /// One over the set of rows that `order` puts in order.
    pub fn ordered(func: Ordered, direct: Vec<Expr>, order: Vec<SortKey>) -> AggExpr {
        let first = order.first().map(|k| k.expr.clone());
        AggExpr {
            order,
            direct,
            ..AggExpr::new(AggFunc::Ordered(func), first)
        }
    }

    /// A regression function over the pairs `(y, x)`.
    pub fn regr(func: Regr, y: Expr, x: Expr) -> AggExpr {
        AggExpr {
            second: Some(x),
            ..AggExpr::new(AggFunc::Regr(func), Some(y))
        }
    }

    /// The expressions it holds that read the input.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let args = self.arg.iter().chain(&self.second);
        args.chain(self.order.iter().map(|k| &k.expr))
            .chain(&self.filter)
    }

    /// The same, to change.
    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        let args = self.arg.iter_mut().chain(&mut self.second);
        args.chain(self.order.iter_mut().map(|k| &mut k.expr))
            .chain(&mut self.filter)
    }

    /// The result type as Postgres 17 gives it: `count` is `bigint`;
    /// `sum` of `smallint` or `integer` is `bigint`, of `bigint` `numeric`;
    /// `avg` of an integer is `numeric`, of a float `double precision`;
    /// both of an `interval` are one.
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
        let second = self.second.as_ref().map(|e| e.ty(input)).transpose()?;
        for k in &self.order {
            k.expr.ty(input)?;
        }
        let two = match self.func {
            AggFunc::Regr(_) | AggFunc::StringAgg => true,
            AggFunc::Json(j) => j.object,
            _ => false,
        };
        if second.is_some() != two {
            return Err(mismatch(format!("{:?} takes other arguments", self.func)));
        }
        use TypeKind::{Bool, Float4, Float8, Int2, Int4, Int8, Numeric};
        let t = match (self.func, arg.kind) {
            (AggFunc::Count, _) => Some(SqlType::INT8),
            (AggFunc::Sum, Int2 | Int4) => Some(SqlType::INT8),
            (AggFunc::Sum, Int8 | Numeric) | (AggFunc::Avg, Int2 | Int4 | Int8 | Numeric) => {
                Some(SqlType::NUMERIC)
            }
            (AggFunc::Sum, Float4) => Some(SqlType::of(Float4)),
            (AggFunc::Sum | AggFunc::Avg, Float8) | (AggFunc::Avg, Float4) => Some(SqlType::FLOAT8),
            (AggFunc::Sum, TypeKind::Money) => Some(SqlType::of(TypeKind::Money)),
            (AggFunc::Sum | AggFunc::Avg, k @ (TypeKind::Interval | TypeKind::Vector)) => {
                Some(SqlType::of(k))
            }
            (AggFunc::Min | AggFunc::Max, TypeKind::Varchar | TypeKind::Text) => {
                Some(SqlType::TEXT)
            }
            (AggFunc::Min | AggFunc::Max, k) if has_min_max(k) => Some(SqlType::of(k)),
            (AggFunc::BoolAnd | AggFunc::BoolOr, Bool) => Some(SqlType::BOOL),
            (AggFunc::BitAnd | AggFunc::BitOr | AggFunc::BitXor, k @ (Int2 | Int4 | Int8)) => {
                Some(SqlType::of(k))
            }
            (AggFunc::BitAnd | AggFunc::BitOr | AggFunc::BitXor, TypeKind::Bit) => {
                Some(SqlType::of(TypeKind::Bit))
            }
            (AggFunc::AnyValue, k) => Some(SqlType::of(k)),
            (AggFunc::ArrayAgg, k @ TypeKind::Array(_)) => Some(SqlType::of(k)),
            (AggFunc::ArrayAgg, k) => k.array().map(SqlType::of),
            (AggFunc::Json(j), _) => Some(match j.binary {
                true => SqlType::JSONB,
                false => SqlType::JSON,
            }),
            (AggFunc::StringAgg, k) => match (is_text(k), k, second.map(|t| t.kind)) {
                (true, _, Some(d)) if is_text(d) => Some(SqlType::TEXT),
                (_, TypeKind::Bytea, Some(TypeKind::Bytea)) => Some(SqlType::of(k)),
                _ => None,
            },
            (AggFunc::VarPop | AggFunc::VarSamp | AggFunc::StddevPop | AggFunc::StddevSamp, k) => {
                match k {
                    Int2 | Int4 | Int8 | Numeric => Some(SqlType::NUMERIC),
                    Float4 | Float8 => Some(SqlType::FLOAT8),
                    _ => None,
                }
            }
            (AggFunc::Regr(f), Float8) if second == Some(SqlType::FLOAT8) => Some(match f {
                Regr::Count => SqlType::INT8,
                _ => SqlType::FLOAT8,
            }),
            (AggFunc::Ordered(f), k) => f.ty(k),
            _ => None,
        };
        t.ok_or_else(|| {
            ExecError::new(
                SqlState::UndefinedFunction,
                format!("function {:?}({arg}) does not exist", self.func),
            )
        })
    }

    /// Whether the result may be null: every aggregate but the counts is
    /// null over no rows.
    pub fn nullable(&self) -> bool {
        !matches!(
            self.func,
            AggFunc::Count | AggFunc::CountStar | AggFunc::Regr(Regr::Count)
        ) && !matches!(self.func, AggFunc::Ordered(f) if f.is_rank())
    }

    /// Fails unless the direct arguments, over the group's `keys`, are what the function takes
    /// for the rows of `input`.
    pub fn check_direct(&self, keys: &[Field], input: &[Field]) -> Result<()> {
        let given = self.direct.iter().map(|e| e.ty(keys));
        let given = given.collect::<Result<Vec<_>>>()?;
        let fits = match (self.func, given.as_slice()) {
            (AggFunc::Ordered(f), given) if f.is_rank() => {
                let keys = self.order.iter().map(|k| k.expr.ty(input));
                let keys = keys.collect::<Result<Vec<_>>>()?;
                keys.len() == given.len() && keys.iter().zip(given).all(|(k, g)| k.kind == g.kind)
            }
            (AggFunc::Ordered(Ordered::Disc | Ordered::Cont), [p]) => p.kind == TypeKind::Float8,
            (AggFunc::Ordered(Ordered::DiscEach | Ordered::ContEach), [p]) => {
                Some(p.kind) == TypeKind::Float8.array()
            }
            (_, given) => {
                given.is_empty() && !matches!(self.func, AggFunc::Ordered(f) if f != Ordered::Mode)
            }
        };
        match fits {
            true => Ok(()),
            false => Err(mismatch(format!(
                "{:?} takes other direct arguments",
                self.func
            ))),
        }
    }
}

fn is_text(k: TypeKind) -> bool {
    matches!(k, TypeKind::Text | TypeKind::Varchar | TypeKind::Name)
}

/// Kinds Postgres 17 has `min` and `max` for, besides the strings: not
/// `boolean`, `bytea`, `uuid`, `macaddr`, `macaddr8`, `json` or `jsonb`.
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
            | TypeKind::TimeTz
            | TypeKind::Timestamp
            | TypeKind::TimestampTz
            | TypeKind::Interval
            | TypeKind::Oid
            | TypeKind::Inet
            | TypeKind::Money
            | TypeKind::Array(_)
    )
}
