//! Operators, functions and casts on single values, with Postgres 17's
//! results and errors. The vectorized kernels call these for the
//! operations they do not write out per type, and the scalar evaluator
//! (the kernels' twin) calls them for everything.

use std::cmp::Ordering;

use super::Style;
pub use super::cast::{assign_cast, cast, char_cut, length_excess, parse};
use super::datetime;
pub use super::like::like;
use super::{bytes, numeric, text};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::{BinaryOp, Func};
use crate::types::{Datum, Numeric, TypeKind, bpchar_trim, float8_cmp};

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

pub(crate) fn float_underflow() -> ExecError {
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

/// `float4pl`, `float4mi`, `float4mul`, `float4div` with their checks.
pub fn float4_arith(op: BinaryOp, a: f32, b: f32) -> Result<f32> {
    let (wide, r) = match op {
        BinaryOp::Add => (f64::from(a) + f64::from(b), a + b),
        BinaryOp::Sub => (f64::from(a) - f64::from(b), a - b),
        BinaryOp::Mul => (f64::from(a) * f64::from(b), a * b),
        BinaryOp::Div => {
            if b == 0.0 && !a.is_nan() {
                return Err(division_by_zero());
            }
            (f64::from(a) / f64::from(b), a / b)
        }
        _ => unreachable!("not float arithmetic: {op:?}"),
    };
    // No pair of `real`s leaves the range of a double, so the wide result
    // tells an overflow or underflow from an infinity or a zero operand.
    if r.is_infinite() && wide.is_finite() {
        return Err(float_overflow());
    }
    if r == 0.0 && wide != 0.0 {
        return Err(float_underflow());
    }
    Ok(r)
}

/// Postgres's comparison of two non-null values of one kind (or two
/// strings, bytewise under the `C` collation).
pub fn cmp(a: &Datum, b: &Datum) -> Ordering {
    match (a, b) {
        (Datum::Bool(x), Datum::Bool(y)) => x.cmp(y),
        (Datum::Int2(x), Datum::Int2(y)) => x.cmp(y),
        (Datum::Int4(x), Datum::Int4(y)) | (Datum::Date(x), Datum::Date(y)) => x.cmp(y),
        (Datum::Int8(x), Datum::Int8(y)) | (Datum::Timestamp(x), Datum::Timestamp(y)) => x.cmp(y),
        (Datum::Oid(x), Datum::Oid(y)) => x.cmp(y),
        (Datum::Float4(x), Datum::Float4(y)) => float8_cmp((*x).into(), (*y).into()),
        (Datum::Float8(x), Datum::Float8(y)) => float8_cmp(*x, *y),
        (Datum::Uuid(x), Datum::Uuid(y)) => x.cmp(y),
        (Datum::Bytea(x), Datum::Bytea(y)) => x.cmp(y),
        (Datum::Bpchar(x), Datum::Bpchar(y)) => {
            bpchar_trim(x.as_bytes()).cmp(bpchar_trim(y.as_bytes()))
        }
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
        (Datum::Float4(x), Datum::Float4(y)) => Datum::Float4(float4_arith(op, *x, *y)?),
        (Datum::Float8(x), Datum::Float8(y)) => Datum::Float8(float_arith(op, *x, *y)?),
        (Datum::Numeric(x), Datum::Numeric(y)) => Datum::Numeric(match op {
            BinaryOp::Add => numeric::add(*x, *y)?,
            BinaryOp::Sub => numeric::sub(*x, *y)?,
            BinaryOp::Mul => numeric::mul(*x, *y)?,
            BinaryOp::Div => numeric::div(*x, *y)?,
            BinaryOp::Mod => numeric::rem(*x, *y)?,
            _ => unreachable!("not numeric arithmetic: {op:?}"),
        }),
        (Datum::Bytea(x), Datum::Bytea(y)) if op == BinaryOp::Concat => {
            Datum::Bytea([&**x, &**y].concat().into())
        }
        // `char(n) LIKE text` matches the padding too (`bpcharlike`).
        (Datum::Text(x) | Datum::Bpchar(x), Datum::Text(y)) => match op {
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
        Datum::Float4(x) => Datum::Float4(-x),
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
        (Func::Abs, [Datum::Float4(x)]) => Datum::Float4(x.abs()),
        (Func::Abs, [Datum::Float8(x)]) => Datum::Float8(x.abs()),
        (Func::Abs, [Datum::Numeric(x)]) => Datum::Numeric(Numeric {
            mantissa: x.mantissa.abs(),
            scale: x.scale,
        }),
        (Func::Lower, [Datum::Text(s)]) => Datum::Text(s.to_ascii_lowercase().into()),
        (Func::Upper, [Datum::Text(s)]) => Datum::Text(s.to_ascii_uppercase().into()),
        (Func::CharLength, [Datum::Text(s)]) => Datum::Int4(s.chars().count() as i32),
        (Func::CharLength, [Datum::Bpchar(s)]) => {
            Datum::Int4(s.trim_end_matches(' ').chars().count() as i32)
        }
        (Func::OctetLength, [Datum::Text(s) | Datum::Bpchar(s)]) => Datum::Int4(s.len() as i32),
        (Func::OctetLength, [Datum::Bytea(b)]) => Datum::Int4(b.len() as i32),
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

/// A value cast to `text`: the type's output function, except that `boolean`
/// gives `true` and `false` (`booltext`), and `char(n)` loses its padding.
pub fn to_text(d: &Datum, style: Style, out: &mut String) {
    match d {
        Datum::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Datum::Bpchar(s) => out.push_str(s.trim_end_matches(' ')),
        _ => output(d, style, out),
    }
}

/// The type's output function, as a result row shows it.
pub fn output(d: &Datum, style: Style, out: &mut String) {
    use std::fmt::Write;
    match d {
        Datum::Null => {}
        Datum::Bool(b) => out.push_str(text::format_bool(*b)),
        Datum::Int2(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Int4(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Int8(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Float4(x) => text::format_float4(*x, style.float_digits, out),
        Datum::Float8(x) => text::format_float8(*x, style.float_digits, out),
        Datum::Numeric(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Text(s) | Datum::Bpchar(s) => out.push_str(s),
        Datum::Bytea(b) => bytes::format_bytea(b, style.bytea, out),
        Datum::Uuid(u) => bytes::format_uuid(*u, out),
        Datum::Oid(x) => write!(out, "{x}").unwrap_or(()),
        Datum::Date(x) => datetime::format_date(*x, style.date, out),
        Datum::Timestamp(x) => datetime::format_timestamp(*x, style.date, out),
        _ => write!(out, "{d:?}").unwrap_or(()),
    }
}

pub(crate) fn int_value(d: &Datum) -> Option<i64> {
    match d {
        Datum::Int2(x) => Some((*x).into()),
        Datum::Int4(x) => Some((*x).into()),
        Datum::Int8(x) => Some(*x),
        _ => None,
    }
}

pub(crate) fn make_int(kind: TypeKind, v: i64) -> Result<Datum> {
    if !int_fits(kind, v) {
        return Err(int_out_of_range(kind));
    }
    Ok(match kind {
        TypeKind::Int2 => Datum::Int2(v as i16),
        TypeKind::Int4 => Datum::Int4(v as i32),
        _ => Datum::Int8(v),
    })
}
