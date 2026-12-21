//! Operators, functions and casts on single values, with Postgres 17's
//! results and errors. The vectorized kernels call these for the
//! operations they do not write out per type, and the scalar evaluator
//! (the kernels' twin) calls them for everything.

use std::cmp::Ordering;

use super::datetime::{self, DateStyle};
use super::eval::Env;
pub use super::like::like;
use super::{numeric, text};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::{BinaryOp, Func};
use crate::types::{Datum, Numeric, SqlType, TypeKind, float8_cmp};

/// `22003` with the message `int2pl` and friends raise.
pub fn int_out_of_range(kind: TypeKind) -> ExecError {
    let name = match kind {
        TypeKind::Int2 => "smallint",
        TypeKind::Int4 => "integer",
        _ => "bigint",
    };
    ExecError::new(
        SqlState::NumericValueOutOfRange,
        format!("{name} out of range"),
    )
}

/// `22012`.
pub fn division_by_zero() -> ExecError {
    ExecError::new(SqlState::DivisionByZero, "division by zero")
}

pub(crate) fn float_overflow() -> ExecError {
    ExecError::new(
        SqlState::NumericValueOutOfRange,
        "value out of range: overflow",
    )
}

fn float_underflow() -> ExecError {
    ExecError::new(
        SqlState::NumericValueOutOfRange,
        "value out of range: underflow",
    )
}

/// Whether `v` fits the integer kind.
#[inline]
pub fn int_fits(kind: TypeKind, v: i64) -> bool {
    match kind {
        TypeKind::Int2 => i16::try_from(v).is_ok(),
        TypeKind::Int4 => i32::try_from(v).is_ok(),
        _ => true,
    }
}

/// Integer arithmetic of one kind, checked as `int4pl`, `int4div`,
/// `int4mod` and friends check it.
pub fn int_arith(op: BinaryOp, kind: TypeKind, a: i64, b: i64) -> Result<i64> {
    let r = match op {
        BinaryOp::Add => a.checked_add(b),
        BinaryOp::Sub => a.checked_sub(b),
        BinaryOp::Mul => a.checked_mul(b),
        BinaryOp::Div => {
            if b == 0 {
                return Err(division_by_zero());
            }
            a.checked_div(b)
        }
        BinaryOp::Mod => {
            if b == 0 {
                return Err(division_by_zero());
            }
            // `int8mod`: x % -1 is 0, never the overflow of MIN % -1.
            Some(if b == -1 { 0 } else { a % b })
        }
        _ => unreachable!("not arithmetic: {op:?}"),
    };
    r.filter(|&v| int_fits(kind, v))
        .ok_or_else(|| int_out_of_range(kind))
}

/// `float8pl`, `float8mi`, `float8mul`, `float8div` with their checks.
pub fn float_arith(op: BinaryOp, a: f64, b: f64) -> Result<f64> {
    match op {
        BinaryOp::Add | BinaryOp::Sub => {
            let r = if op == BinaryOp::Add { a + b } else { a - b };
            if r.is_infinite() && a.is_finite() && b.is_finite() {
                return Err(float_overflow());
            }
            Ok(r)
        }
        BinaryOp::Mul => {
            let r = a * b;
            if r.is_infinite() && a.is_finite() && b.is_finite() {
                return Err(float_overflow());
            }
            if r == 0.0 && a != 0.0 && b != 0.0 {
                return Err(float_underflow());
            }
            Ok(r)
        }
        BinaryOp::Div => {
            if b == 0.0 && !a.is_nan() {
                return Err(division_by_zero());
            }
            let r = a / b;
            if r.is_infinite() && a.is_finite() {
                return Err(float_overflow());
            }
            if r == 0.0 && a != 0.0 && b.is_finite() {
                return Err(float_underflow());
            }
            Ok(r)
        }
        _ => unreachable!("not float arithmetic: {op:?}"),
    }
}

/// Postgres's comparison of two non-null values of one kind (or two
/// strings, bytewise under the `C` collation).
pub fn cmp(a: &Datum, b: &Datum) -> Ordering {
    match (a, b) {
        (Datum::Bool(x), Datum::Bool(y)) => x.cmp(y),
        (Datum::Int2(x), Datum::Int2(y)) => x.cmp(y),
        (Datum::Int4(x), Datum::Int4(y)) | (Datum::Date(x), Datum::Date(y)) => x.cmp(y),
        (Datum::Int8(x), Datum::Int8(y)) | (Datum::Timestamp(x), Datum::Timestamp(y)) => x.cmp(y),
        (Datum::Float8(x), Datum::Float8(y)) => float8_cmp(*x, *y),
        (Datum::Numeric(x), Datum::Numeric(y)) => numeric::cmp(*x, *y),
        (Datum::Text(x), Datum::Text(y)) => x.as_bytes().cmp(y.as_bytes()),
        _ => panic!("compare of {a:?} with {b:?}"),
    }
}

/// A comparison operator's result on two non-null values.
pub fn compare(op: BinaryOp, o: Ordering) -> bool {
    match op {
        BinaryOp::Eq | BinaryOp::IsNotDistinctFrom => o == Ordering::Equal,
        BinaryOp::Ne | BinaryOp::IsDistinctFrom => o != Ordering::Equal,
        BinaryOp::Lt => o == Ordering::Less,
        BinaryOp::Le => o != Ordering::Greater,
        BinaryOp::Gt => o == Ordering::Greater,
        BinaryOp::Ge => o != Ordering::Less,
        _ => unreachable!("not a comparison: {op:?}"),
    }
}

/// An arithmetic or string operator on two non-null values of one kind.
pub fn binary(op: BinaryOp, a: &Datum, b: &Datum) -> Result<Datum> {
    Ok(match (a, b) {
        (Datum::Int2(x), Datum::Int2(y)) => {
            Datum::Int2(int_arith(op, TypeKind::Int2, (*x).into(), (*y).into())? as i16)
        }
        (Datum::Int4(x), Datum::Int4(y)) => {
            Datum::Int4(int_arith(op, TypeKind::Int4, (*x).into(), (*y).into())? as i32)
        }
        (Datum::Int8(x), Datum::Int8(y)) => Datum::Int8(int_arith(op, TypeKind::Int8, *x, *y)?),
        (Datum::Float8(x), Datum::Float8(y)) => Datum::Float8(float_arith(op, *x, *y)?),
        (Datum::Numeric(x), Datum::Numeric(y)) => Datum::Numeric(match op {
            BinaryOp::Add => numeric::add(*x, *y)?,
            BinaryOp::Sub => numeric::sub(*x, *y)?,
            BinaryOp::Mul => numeric::mul(*x, *y)?,
            BinaryOp::Div => numeric::div(*x, *y)?,
            BinaryOp::Mod => numeric::rem(*x, *y)?,
            _ => unreachable!("not numeric arithmetic: {op:?}"),
        }),
        (Datum::Text(x), Datum::Text(y)) => match op {
            BinaryOp::Concat => Datum::Text(format!("{x}{y}").into()),
            BinaryOp::Like | BinaryOp::NotLike | BinaryOp::ILike | BinaryOp::NotILike => {
                let ci = matches!(op, BinaryOp::ILike | BinaryOp::NotILike);
                let m = like(x.as_bytes(), y.as_bytes(), ci)?;
                Datum::Bool(m != matches!(op, BinaryOp::NotLike | BinaryOp::NotILike))
            }
            _ => unreachable!("not a string operator: {op:?}"),
        },
        _ => panic!("operator {op:?} on {a:?} and {b:?}"),
    })
}

/// Unary minus, checked.
pub fn neg(a: &Datum) -> Result<Datum> {
    Ok(match a {
        Datum::Int2(x) => Datum::Int2(
            x.checked_neg()
                .ok_or_else(|| int_out_of_range(TypeKind::Int2))?,
        ),
        Datum::Int4(x) => Datum::Int4(
            x.checked_neg()
                .ok_or_else(|| int_out_of_range(TypeKind::Int4))?,
        ),
        Datum::Int8(x) => Datum::Int8(
            x.checked_neg()
                .ok_or_else(|| int_out_of_range(TypeKind::Int8))?,
        ),
        Datum::Float8(x) => Datum::Float8(-x),
        Datum::Numeric(x) => Datum::Numeric(Numeric {
            mantissa: -x.mantissa,
            scale: x.scale,
        }),
        _ => panic!("minus of {a:?}"),
    })
}

/// A scalar function on non-null arguments (every one is strict).
pub fn func(f: Func, args: &[Datum]) -> Result<Datum> {
    Ok(match (f, args) {
        (Func::Abs, [Datum::Int2(x)]) => Datum::Int2(
            x.checked_abs()
                .ok_or_else(|| int_out_of_range(TypeKind::Int2))?,
        ),
        (Func::Abs, [Datum::Int4(x)]) => Datum::Int4(
            x.checked_abs()
                .ok_or_else(|| int_out_of_range(TypeKind::Int4))?,
        ),
        (Func::Abs, [Datum::Int8(x)]) => Datum::Int8(
            x.checked_abs()
                .ok_or_else(|| int_out_of_range(TypeKind::Int8))?,
        ),
        (Func::Abs, [Datum::Float8(x)]) => Datum::Float8(x.abs()),
        (Func::Abs, [Datum::Numeric(x)]) => Datum::Numeric(Numeric {
            mantissa: x.mantissa.abs(),
            scale: x.scale,
        }),
        (Func::Lower, [Datum::Text(s)]) => Datum::Text(s.to_ascii_lowercase().into()),
        (Func::Upper, [Datum::Text(s)]) => Datum::Text(s.to_ascii_uppercase().into()),
        (Func::CharLength, [Datum::Text(s)]) => Datum::Int4(s.chars().count() as i32),
        (Func::OctetLength, [Datum::Text(s)]) => Datum::Int4(s.len() as i32),
        (Func::Substr, [Datum::Text(s), Datum::Int4(start)]) => {
            Datum::Text(substr(s, *start, None)?.into())
        }
        (Func::Substr, [Datum::Text(s), Datum::Int4(start), Datum::Int4(n)]) => {
            Datum::Text(substr(s, *start, Some(*n))?.into())
        }
        (Func::Floor, [Datum::Float8(x)]) => Datum::Float8(x.floor()),
        (Func::Ceil, [Datum::Float8(x)]) => Datum::Float8(x.ceil()),
        (Func::Round, [Datum::Float8(x)]) => Datum::Float8(x.round_ties_even()),
        (Func::Sqrt, [Datum::Float8(x)]) => {
            if *x < 0.0 {
                return Err(ExecError::new(
                    SqlState::InvalidArgumentForPowerFunction,
                    "cannot take square root of a negative number",
                ));
            }
            Datum::Float8(x.sqrt())
        }
        _ => panic!("function {f:?} on {args:?}"),
    })
}

/// `text_substring`: 1-based start, which may be zero or negative.
pub fn substr(s: &str, start: i32, count: Option<i32>) -> Result<&str> {
    let s1 = start.max(1);
    let take = match count {
        None => None,
        Some(n) if n < 0 => {
            return Err(ExecError::new(
                SqlState::SubstringError,
                "negative substring length not allowed",
            ));
        }
        Some(n) => match start.checked_add(n) {
            None => None,
            Some(e) if e < 1 => return Ok(""),
            Some(e) => Some((e - s1).max(0) as usize),
        },
    };
    let mut chars = s.char_indices().skip((s1 - 1) as usize);
    let Some((from, _)) = chars.next() else {
        return Ok("");
    };
    let to = match take {
        None => s.len(),
        Some(0) => from,
        Some(n) => s[from..]
            .char_indices()
            .nth(n)
            .map_or(s.len(), |(i, _)| from + i),
    };
    Ok(&s[from..to])
}

/// A value's text form: the type's output function, except that `boolean`
/// casts to `true` and `false` (`booltext`), not `t` and `f`.
pub fn to_text(d: &Datum, style: DateStyle, out: &mut String) {
    match d {
        Datum::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        _ => output(d, style, out),
    }
}

/// The type's output function, as a result row shows it.
pub fn output(d: &Datum, style: DateStyle, out: &mut String) {
    use std::fmt::Write;
    match d {
        Datum::Null => {}
        Datum::Bool(b) => out.push_str(text::format_bool(*b)),
        Datum::Int2(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Int4(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Int8(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Float8(x) => text::format_float8(*x, out),
        Datum::Numeric(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Text(s) => out.push_str(s),
        Datum::Date(x) => datetime::format_date(*x, style, out),
        Datum::Timestamp(x) => datetime::format_timestamp(*x, style, out),
        _ => write!(out, "{d:?}").unwrap_or(()),
    }
}

fn int_value(d: &Datum) -> Option<i64> {
    match d {
        Datum::Int2(x) => Some((*x).into()),
        Datum::Int4(x) => Some((*x).into()),
        Datum::Int8(x) => Some(*x),
        _ => None,
    }
}

fn make_int(kind: TypeKind, v: i64) -> Result<Datum> {
    if !int_fits(kind, v) {
        return Err(int_out_of_range(kind));
    }
    Ok(match kind {
        TypeKind::Int2 => Datum::Int2(v as i16),
        TypeKind::Int4 => Datum::Int4(v as i32),
        _ => Datum::Int8(v),
    })
}

/// The assignment cast of a non-null value to a column of type `to`.
/// Differs from [`cast`] only for `varchar(n)`: Postgres's
/// `varchar(.., isExplicit = false)` raises `22001` where a non-space
/// follows the first `n` characters, and drops trailing spaces otherwise.
/// `bpchar(.., isExplicit = false)` raises the same way for `char(n)`
/// ("character(n)"): the `bpchar` port must extend this, not only `cast`.
pub fn assign_cast(d: &Datum, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    if to.is_varchar_n()
        && let Some(n) = to.max_chars()
        && let Datum::Text(s) = cast(d, SqlType::of(TypeKind::Varchar), env)?
    {
        return Ok(match varchar_excess(s.as_bytes(), n)? {
            Some(cut) => Datum::Text(s[..cut].into()),
            None => Datum::Text(s),
        });
    }
    cast(d, to, env)
}

/// Where an assignment to `varchar(n)` cuts `b`, `None` when it fits;
/// `22001` when a non-space follows the first `n` characters.
pub fn varchar_excess(b: &[u8], n: i32) -> Result<Option<usize>> {
    let Some(cut) = char_cut(b, n) else {
        return Ok(None);
    };
    if b[cut..].iter().all(|&c| c == b' ') {
        Ok(Some(cut))
    } else {
        Err(ExecError::new(
            SqlState::StringDataRightTruncation,
            format!("value too long for type character varying({n})"),
        ))
    }
}

/// The byte where UTF-8 `b`'s character after the first `n` starts, if
/// it has more than `n`: Postgres's `pg_mbcharcliplen`.
pub fn char_cut(b: &[u8], n: i32) -> Option<usize> {
    let n = usize::try_from(n).unwrap_or(0);
    if b.len() <= n {
        return None;
    }
    // UTF-8 lead bytes start the characters.
    let mut leads = b.iter().enumerate().filter(|&(_, &c)| c & 0xC0 != 0x80);
    leads.nth(n).map(|(i, _)| i)
}

/// `CAST(d AS to)` for a non-null value.
pub fn cast(d: &Datum, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    let k = to.kind;
    let out = match (d, k) {
        (_, TypeKind::Text | TypeKind::Varchar) => {
            let mut s = String::new();
            to_text(d, env.date_style, &mut s);
            if let Some(n) = to.max_chars()
                && let Some((i, _)) = s.char_indices().nth(n as usize)
            {
                // An explicit cast to varchar(n) truncates, as Postgres's does.
                s.truncate(i);
            }
            Datum::Text(s.into())
        }
        (Datum::Text(s), _) => parse(s, to, env)?,
        (_, TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8) => match d {
            Datum::Float8(x) => {
                let r = x.round_ties_even();
                // `FLOAT8_FITS_IN_INT64`: [MIN, -MIN), which also refuses NaN.
                let fits = match k {
                    TypeKind::Int2 => (-32768.0..32768.0).contains(&r),
                    TypeKind::Int4 => (-2_147_483_648.0..2_147_483_648.0).contains(&r),
                    _ => (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&r),
                };
                if !fits {
                    return Err(int_out_of_range(k));
                }
                make_int(k, r as i64)?
            }
            Datum::Numeric(n) => {
                let name = match k {
                    TypeKind::Int2 => "smallint",
                    TypeKind::Int4 => "integer",
                    _ => "bigint",
                };
                make_int(
                    k,
                    numeric::to_i64(*n, name)?.ok_or_else(|| int_out_of_range(k))?,
                )?
            }
            Datum::Bool(b) => make_int(k, i64::from(*b))?,
            _ => make_int(
                k,
                int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")),
            )?,
        },
        (_, TypeKind::Float8) => Datum::Float8(match d {
            Datum::Float8(x) => *x,
            Datum::Numeric(n) => numeric::to_f64(*n),
            _ => int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")) as f64,
        }),
        (_, TypeKind::Numeric) => {
            let n = match d {
                Datum::Numeric(n) => *n,
                Datum::Float8(x) => numeric::from_f64(*x)?,
                _ => Numeric::from_i64(
                    int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")),
                ),
            };
            Datum::Numeric(match to.precision_scale() {
                Some((p, s)) => numeric::apply_typmod(n, p, s)?,
                None => n,
            })
        }
        (Datum::Int4(x), TypeKind::Bool) => Datum::Bool(*x != 0),
        (Datum::Bool(_), TypeKind::Bool) => d.clone(),
        (Datum::Date(x), TypeKind::Timestamp) => {
            timestamp_typmod(datetime::date_to_timestamp(*x)?, to)?
        }
        (Datum::Timestamp(x), TypeKind::Date) => Datum::Date(datetime::timestamp_to_date(*x)),
        (Datum::Timestamp(x), TypeKind::Timestamp) => timestamp_typmod(*x, to)?,
        (Datum::Date(_), TypeKind::Date) => d.clone(),
        _ => return Err(ExecError::unsupported(format!("cast of {d:?} to {to}"))),
    };
    Ok(out)
}

/// A timestamp rounded to `to`'s precision, if it declares one.
fn timestamp_typmod(t: i64, to: SqlType) -> Result<Datum> {
    Ok(Datum::Timestamp(match to.time_precision() {
        Some(p) => datetime::round_timestamp(t, p)?,
        None => t,
    }))
}

/// The type's input function on text.
pub fn parse(s: &str, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    Ok(match to.kind {
        TypeKind::Bool => Datum::Bool(text::parse_bool(s)?),
        TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 => {
            make_int(to.kind, text::parse_int(s, to.kind)?)?
        }
        TypeKind::Float8 => Datum::Float8(text::parse_float8(s)?),
        TypeKind::Numeric => {
            let n = numeric::parse(s)?;
            Datum::Numeric(match to.precision_scale() {
                Some((p, sc)) => numeric::apply_typmod(n, p, sc)?,
                None => n,
            })
        }
        TypeKind::Date => Datum::Date(datetime::parse_date(s, env.date_style, env.now)?),
        TypeKind::Timestamp => {
            timestamp_typmod(datetime::parse_timestamp(s, env.date_style, env.now)?, to)?
        }
        _ => return Err(ExecError::unsupported(format!("input of type {to}"))),
    })
}
