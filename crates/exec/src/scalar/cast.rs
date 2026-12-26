//! Casts on single values: `CAST`, the assignment cast, and the types'
//! input functions.

use super::bits::Bits;
use super::eval::Env;
use super::net::Net;
use super::ops::{
    float_overflow, float_underflow, int_fits, int_out_of_range, int_value, make_int, to_text,
};
use super::{
    array, bits, bytes, datetime, interval_in, json,
    jsonpath::{jsonpath_in, jsonpath_out},
    mac, money, name, numeric, regs, text, time, timestamptz, vector,
};
use crate::error::{ExecError, Result, SqlState};
use crate::func::Func;
use crate::scalar::{record, search};
use crate::types::array::ArrayRef;
use crate::types::record::RecordRef;
use crate::types::{Datum, Numeric, SqlType, TypeKind};

/// The assignment cast of a non-null value to a column of type `to`.
/// Differs from [`cast`] only for `varchar(n)`, `char(n)`, `bit(n)`, `varbit(n)` and arrays of them: Postgres's
/// `varchar(.., isExplicit = false)` and `bpchar(.., isExplicit = false)`
/// raise `22001` where a non-space follows the first `n` characters, and
/// drop trailing spaces otherwise.
pub fn assign_cast(d: &Datum, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    if !to.has_length() {
        return cast(d, to, env);
    }
    if let Some(element) = to.element() {
        return array::cast(d, element, env, assign_cast);
    }
    Ok(match cast(d, SqlType::of(to.kind), env)? {
        Datum::Text(s) => match length_excess(s.as_bytes(), to)? {
            Some(cut) => Datum::Text(s[..cut].into()),
            None => Datum::Text(s),
        },
        Datum::Bpchar(s) => {
            let cut = length_excess(s.as_bytes(), to)?.unwrap_or(s.len());
            Datum::Bpchar(bpchar_pad(&s[..cut], to.max_chars().unwrap_or(0)))
        }
        other => lengthened(other, to, false, env)?,
    })
}

/// A `bit` or `bit varying` of the length of its type, if that has one.
fn lengthened(d: Datum, to: SqlType, explicit: bool, env: &Env<'_>) -> Result<Datum> {
    match Func::lengthening(to.kind) {
        Some(f) if to.typmod > 0 => {
            f.call(&[d, Datum::Int4(to.typmod), Datum::Bool(explicit)], env)
        }
        _ => Ok(d),
    }
}

/// Where an assignment to `varchar(n)` or `char(n)` cuts `b`, `None` when
/// it fits; `22001` when a non-space follows the first `n` characters.
pub fn length_excess(b: &[u8], to: SqlType) -> Result<Option<usize>> {
    let Some(cut) = to.max_chars().and_then(|n| char_cut(b, n)) else {
        return Ok(None);
    };
    if b[cut..].iter().all(|&c| c == b' ') {
        Ok(Some(cut))
    } else {
        Err(ExecError::new(
            SqlState::StringDataRightTruncation,
            format!("value too long for type {to}"),
        ))
    }
}

/// `s`, of at most `n` characters, padded with blanks to `n`.
fn bpchar_pad(s: &str, n: i32) -> Box<str> {
    let missing = usize::try_from(n)
        .unwrap_or(0)
        .saturating_sub(s.chars().count());
    let mut out = String::with_capacity(s.len() + missing);
    out.push_str(s);
    out.extend(std::iter::repeat_n(' ', missing));
    out.into()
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
        (_, TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar | TypeKind::Name) => {
            let mut s = String::new();
            match d {
                // The padding stays, for the new length to judge.
                Datum::Bpchar(b) if matches!(k, TypeKind::Bpchar | TypeKind::Name) => s.push_str(b),
                Datum::Array(b) => {
                    array::Printer::new(env.budget).print(&ArrayRef::of(b), env.style, &mut s)?;
                }
                Datum::Jsonb(b) => json::jsonb_out(b, env.budget, &mut s)?,
                Datum::JsonPath(p) => jsonpath_out(p.as_bytes(), env.budget, &mut s)?,
                Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b) => {
                    Bits::of(b).print(env.budget, &mut s)?;
                }
                Datum::Packed(TypeKind::Record, b) => {
                    record::print(&RecordRef::of(b), env.style, env.budget, &mut s)?;
                }
                // By way of its output, for want of a cast.
                Datum::Bool(b) if k == TypeKind::Name => s.push(if *b { 't' } else { 'f' }),
                _ => to_text(d, env.style, &mut s),
            }
            if let Some(n) = to.max_chars()
                && let Some(cut) = char_cut(s.as_bytes(), n)
            {
                // An explicit cast to a length truncates, as Postgres's does.
                s.truncate(cut);
            }
            if k == TypeKind::Name {
                s.truncate(name::cut(s.as_bytes()));
                if let Datum::Bpchar(_) = d {
                    s.truncate(s.trim_end_matches(' ').len());
                }
            }
            match (k, to.max_chars()) {
                (TypeKind::Bpchar, Some(n)) => Datum::Bpchar(bpchar_pad(&s, n)),
                (TypeKind::Bpchar, None) => Datum::Bpchar(s.into()),
                _ => Datum::Text(s.into()),
            }
        }
        (Datum::Json(_), TypeKind::Json)
        | (Datum::Jsonb(_), TypeKind::Jsonb)
        | (Datum::JsonPath(_), TypeKind::JsonPath) => d.clone(),
        (Datum::Jsonb(b), TypeKind::Json) => {
            let mut s = String::new();
            json::jsonb_out(b, env.budget, &mut s)?;
            Datum::Json(s.into())
        }
        (Datum::Jsonb(_), _) if let Some(f) = Func::casting(TypeKind::Jsonb, k) => {
            cast(&f.call(std::slice::from_ref(d), env)?, to, env)?
        }
        (Datum::Text(s) | Datum::Bpchar(s) | Datum::Json(s), _) => parse(s, to, env)?,
        (Datum::Packed(TypeKind::Bit | TypeKind::Varbit, b), TypeKind::Bit | TypeKind::Varbit) => {
            lengthened(Datum::Packed(k, b.clone()), to, true, env)?
        }
        (Datum::Packed(TypeKind::Vector, _), TypeKind::Vector) => {
            lengthened(d.clone(), to, true, env)?
        }
        (Datum::Array(_), TypeKind::Vector)
            if let Some(f) = d.kind().and_then(|from| Func::casting(from, k)) =>
        {
            f.call(&[d.clone(), Datum::Int4(to.typmod), Datum::Bool(true)], env)?
        }
        (Datum::Packed(TypeKind::Vector, _), TypeKind::Array(_))
            if let Some(f) = Func::casting(TypeKind::Vector, k) =>
        {
            f.call(&[d.clone(), Datum::Int4(to.typmod), Datum::Bool(true)], env)?
        }
        (Datum::Int4(_) | Datum::Int8(_), TypeKind::Bit)
            if let Some(f) = d.kind().and_then(|from| Func::casting(from, k)) =>
        {
            f.call(&[d.clone(), Datum::Int4(to.typmod)], env)?
        }
        (Datum::Word(TypeKind::Char, x), TypeKind::Int4) => Datum::Int4(name::char_int(*x)),
        (Datum::Packed(TypeKind::Bit, _), TypeKind::Int4 | TypeKind::Int8)
            if let Some(f) = Func::casting(TypeKind::Bit, k) =>
        {
            f.call(std::slice::from_ref(d), env)?
        }
        (Datum::Array(_), TypeKind::Array(_)) => {
            array::cast(d, to.element().unwrap_or(to), env, cast)?
        }
        // One number of an object to another; as text it was above.
        (Datum::Oid(_) | Datum::Word(..), _)
            if k.is_oid() && d.kind().is_some_and(TypeKind::is_oid) =>
        {
            oid(k, oid_of(d))
        }
        (Datum::Word(from, x), TypeKind::Int4 | TypeKind::Int8) if from.is_oid() => {
            cast(&Datum::Oid(*x as u32), to, env)?
        }
        (Datum::Int2(_) | Datum::Int4(_) | Datum::Int8(_), _)
            if k.is_oid() && k != TypeKind::Oid =>
        {
            oid(k, oid_of(&cast(d, SqlType::OID, env)?))
        }
        (Datum::Packed(from, b), TypeKind::Array(_)) if from.vector_element().is_some() => {
            cast(&Datum::Array(b.clone()), to, env)?
        }
        (Datum::Oid(x), TypeKind::Int4) => Datum::Int4(*x as i32),
        (Datum::Oid(x), TypeKind::Int8) => Datum::Int8((*x).into()),
        (Datum::Int4(x), TypeKind::Oid) => Datum::Oid(*x as u32),
        (Datum::Int2(_) | Datum::Int8(_), TypeKind::Oid) => {
            // `int2` widens to `int4` and keeps its bits; `int8` is checked.
            let v = int_value(d).unwrap_or(0);
            Datum::Oid(match d {
                Datum::Int2(x) => i32::from(*x) as u32,
                _ => u32::try_from(v).map_err(|_| {
                    ExecError::new(SqlState::NumericValueOutOfRange, "OID out of range")
                })?,
            })
        }
        (_, TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8) => match d {
            Datum::Float4(x) => make_int(k, float_to_int((*x).into(), k)?)?,
            Datum::Float8(x) => make_int(k, float_to_int(*x, k)?)?,
            Datum::Numeric(n) => make_int(k, numeric_to_int(*n, k)?)?,
            Datum::Bool(b) => make_int(k, i64::from(*b))?,
            _ => make_int(
                k,
                int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")),
            )?,
        },
        (_, TypeKind::Float4) => Datum::Float4(match d {
            Datum::Float4(x) => *x,
            Datum::Float8(x) => float8_to_float4(*x)?,
            Datum::Numeric(n) => numeric::to_f32(*n)?,
            _ => int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")) as f32,
        }),
        (_, TypeKind::Float8) => Datum::Float8(match d {
            Datum::Float4(x) => f64::from(*x),
            Datum::Float8(x) => *x,
            Datum::Numeric(n) => to_float8(*n)?,
            _ => int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")) as f64,
        }),
        (_, TypeKind::Numeric) => {
            let n = match d {
                Datum::Numeric(n) => *n,
                Datum::Float4(x) => numeric::from_f32(*x)?,
                Datum::Float8(x) => numeric::from_f64(*x)?,
                Datum::Word(TypeKind::Money, x) => money::to_numeric(*x),
                _ => Numeric::from_i64(
                    int_value(d).unwrap_or_else(|| panic!("cast of {d:?} to {to}")),
                ),
            };
            Datum::Numeric(match to.precision_scale() {
                Some((p, s)) => numeric::apply_typmod(n, p, s)?,
                None => n,
            })
        }
        (Datum::Packed(TypeKind::Cidr, b), TypeKind::Inet) => Datum::Packed(k, b.clone()),
        (Datum::Int4(x), TypeKind::Bool) => Datum::Bool(*x != 0),
        (Datum::Bool(_), TypeKind::Bool) => d.clone(),
        (Datum::Date(_), TypeKind::Date)
        | (Datum::Bytea(_), TypeKind::Bytea)
        | (Datum::Uuid(_), TypeKind::Uuid) => d.clone(),
        _ if d.kind() == Some(k) => rounded(d.clone(), to, env)?,
        _ if let Some(f) = d.kind().and_then(|from| Func::casting(from, k)) => {
            rounded(f.call(std::slice::from_ref(d), env)?, to, env)?
        }
        _ => return Err(ExecError::unsupported(format!("cast of {d:?} to {to}"))),
    };
    Ok(out)
}

/// The number of an object as a value of `kind`.
fn oid(kind: TypeKind, x: u32) -> Datum {
    match kind {
        TypeKind::Oid => Datum::Oid(x),
        _ => Datum::Word(kind, x.into()),
    }
}

/// The number that a value of such a kind is.
fn oid_of(d: &Datum) -> u32 {
    match d {
        Datum::Oid(x) => *x,
        Datum::Word(_, x) => *x as u32,
        _ => 0,
    }
}

/// A float rounded to the integer type `k`, to even from half way.
#[inline]
pub(crate) fn float_to_int(x: f64, k: TypeKind) -> Result<i64> {
    let r = x.round_ties_even();
    // `FLOAT8_FITS_IN_INT64`: [MIN, -MIN), which also refuses NaN.
    let fits = match k {
        TypeKind::Int2 => (-32768.0..32768.0).contains(&r),
        TypeKind::Int4 => (-2_147_483_648.0..2_147_483_648.0).contains(&r),
        _ => (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&r),
    };
    match fits {
        true => Ok(r as i64),
        false => Err(int_out_of_range(k)),
    }
}

/// A `numeric` rounded to the integer type `k`, away from zero from half way.
#[inline]
pub(crate) fn numeric_to_int(n: Numeric, k: TypeKind) -> Result<i64> {
    let name = match k {
        TypeKind::Int2 => "smallint",
        TypeKind::Int4 => "integer",
        _ => "bigint",
    };
    numeric::to_i64(n, name)?
        .filter(|v| int_fits(k, *v))
        .ok_or_else(|| int_out_of_range(k))
}

/// `numeric_float8`: [`numeric::to_f64`], and `22003` for a value too near zero for a double.
pub(crate) fn to_float8(n: Numeric) -> Result<f64> {
    let v = numeric::to_f64(n);
    if v == 0.0 && n.mantissa != 0 {
        return text::parse_float8(&n.to_string());
    }
    Ok(v)
}

/// `dtof`: the nearest `real`, `22003` when a finite value overflows or a
/// nonzero one vanishes.
pub fn float8_to_float4(x: f64) -> Result<f32> {
    let r = x as f32;
    if r.is_infinite() && x.is_finite() {
        return Err(float_overflow());
    }
    if r == 0.0 && x != 0.0 {
        return Err(float_underflow());
    }
    Ok(r)
}

/// A date or time as `to` declares it, if it has a typmod.
fn rounded(d: Datum, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    match Func::rounding(to.kind) {
        Some(f) if to.typmod >= 0 => f.call(&[d, Datum::Int4(to.typmod)], env),
        _ => Ok(d),
    }
}

/// The type's input function given the type's modifier, as for a value that
/// goes to a column: one too long is refused, not cut, and the fields of an
/// `interval` say what a number without a unit counts. A cast of a text
/// reads it first and applies the modifier then, as [`parse`] does.
pub fn input(s: &str, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    if to.typmod < 0 {
        return parse(s, to, env);
    }
    let one = to.element().unwrap_or(to);
    let bits = one.max_bits().is_some();
    if !bits && (one.kind != TypeKind::Interval || one.typmod < 0) {
        if !to.has_length() {
            return parse(s, to, env);
        }
        return assign_cast(&parse(s, SqlType::of(to.kind), env)?, to, env);
    }
    if one != to {
        let mut out = Vec::new();
        array::Input::new(one, env)
            .typed()
            .read(s.as_bytes(), &mut out)?;
        return Ok(Datum::Array(out.into()));
    }
    if !bits {
        let v = interval_in(s.as_bytes(), to.typmod, env.style)?;
        return Ok(Datum::Interval(v));
    }
    let fits = |s: &str| lengthened(parse(s, SqlType::of(to.kind), env)?, to, false, env);
    let read = fits(s);
    if read.is_err() {
        // Postgres counts the digits before it looks at them.
        fits(&"0".repeat(bits::count(s)))?;
    }
    read
}

/// The type's input function on text.
pub fn parse(s: &str, to: SqlType, env: &Env<'_>) -> Result<Datum> {
    let b = s.as_bytes();
    Ok(match to.kind {
        TypeKind::Bool => Datum::Bool(text::parse_bool(s)?),
        TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 => {
            make_int(to.kind, text::parse_int(s, to.kind)?)?
        }
        TypeKind::Float4 => Datum::Float4(text::parse_float4(s)?),
        TypeKind::Float8 => Datum::Float8(text::parse_float8(s)?),
        TypeKind::Bytea => {
            let mut out = Vec::new();
            bytes::parse_bytea(s, &mut out)?;
            Datum::Bytea(out.into())
        }
        TypeKind::Uuid => Datum::Uuid(bytes::parse_uuid(s)?),
        TypeKind::Void => Datum::Text("".into()),
        k if k.is_oid() => oid(k, regs::read(k, s, &env.style.names)?),
        k @ (TypeKind::Int2Vector | TypeKind::OidVector) => regs::read_vector(k, s)?,
        TypeKind::Macaddr => Datum::Word(to.kind, mac::parse(s)? as i64),
        TypeKind::Macaddr8 => Datum::Word(to.kind, mac::wide_key(mac::parse8(s)?)),
        TypeKind::Money => Datum::Word(to.kind, money::parse(b)?),
        TypeKind::Char => Datum::Word(to.kind, name::parse_char(b).into()),
        TypeKind::Bit | TypeKind::Varbit => {
            let mut out = Vec::new();
            bits::parse(s, &mut out)?;
            lengthened(Datum::Packed(to.kind, out.into()), to, true, env)?
        }
        TypeKind::Inet | TypeKind::Cidr => Net::parse(s, to.kind)?.datum(to.kind),
        TypeKind::Vector => {
            let mut out = Vec::new();
            vector::read(s, &mut out)?;
            lengthened(Datum::Packed(to.kind, out.into()), to, true, env)?
        }
        k if search::is(k) => {
            let _held = search::reading(env.budget, s.len())?;
            let mut out = Vec::new();
            search::read(k, s, &mut out)?;
            Datum::Packed(k, out.into())
        }
        TypeKind::Numeric => {
            let n = numeric::parse(s)?;
            Datum::Numeric(match to.precision_scale() {
                Some((p, sc)) => numeric::apply_typmod(n, p, sc)?,
                None => n,
            })
        }
        TypeKind::Date => Datum::Date(datetime::date_in(b, env.style, env.now)?),
        TypeKind::Interval => rounded(Datum::Interval(interval_in(b, -1, env.style)?), to, env)?,
        TypeKind::Time => rounded(Datum::Time(time::time_in(b, env.style, env.now)?), to, env)?,
        TypeKind::TimeTz => {
            let t = time::timetz_in(b, env.style, env.now)?;
            rounded(Datum::TimeTz(t), to, env)?
        }
        TypeKind::Timestamp => {
            let t = datetime::timestamp_in(b, env.style, env.now)?;
            rounded(Datum::Timestamp(t), to, env)?
        }
        TypeKind::TimestampTz => {
            let t = timestamptz::timestamptz_in(b, env.style, env.now)?;
            rounded(Datum::TimestampTz(t), to, env)?
        }
        TypeKind::Array(_) => {
            let element = to.element().unwrap_or(to);
            let mut out = Vec::new();
            // A length cuts and pads what was read, as a cast does.
            let read = match element.has_length() {
                true => SqlType::of(element.kind),
                false => element,
            };
            array::Input::new(read, env).read(b, &mut out)?;
            let d = Datum::Array(out.into());
            match element.has_length() {
                true => array::cast(&d, element, env, cast)?,
                false => d,
            }
        }
        TypeKind::Json => {
            json::check(b)?;
            Datum::Json(s.into())
        }
        TypeKind::Jsonb => json::jsonb_in(s, env.budget)?,
        TypeKind::JsonPath => jsonpath_in(s, env.budget)?,
        TypeKind::Bm25Query => super::ranked::read(s),
        TypeKind::PgNodeTree => {
            let e = "cannot accept a value of type pg_node_tree";
            return Err(ExecError::new(SqlState::FeatureNotSupported, e));
        }
        TypeKind::Record => {
            let e = "input of anonymous composite types is not implemented";
            return Err(ExecError::new(SqlState::FeatureNotSupported, e));
        }
        TypeKind::AclItem => return Err(ExecError::unsupported("a value of type aclitem")),
        _ => cast(&Datum::Text(s.into()), to, env)?,
    })
}
