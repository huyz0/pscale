//! `Bind`'s parameters, in text and in binary, as each type's input and receive functions read
//! them.

use pscale_exec::ExecError;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::name::cut;
use pscale_exec::scalar::ops::cast;
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Datum, Interval, Numeric, SqlType as ExecType, TimeTz, TypeKind};
use pscale_sql::types::{self, SqlType};
use pscale_wire::{Format, Params, PgError};

use crate::arrays;
use crate::bits;
use crate::error::{Failure, Result, fail};
use crate::nets;
use crate::rows::{JSONB_VERSION, JSONPATH_VERSION};
use crate::vectors;

/// The executor's type of a parameter.
fn kind(oid: u32) -> Result<TypeKind> {
    let of = match oid {
        types::UNKNOWN => types::TEXT,
        oid => oid,
    };
    match TypeKind::of_oid(of) {
        Some(kind) => Ok(kind),
        None => {
            let name = types::type_name(oid);
            let e = format!("a parameter of type {name} is not supported");
            fail(b"0A000", e)
        }
    }
}

/// The parameters' values under their types.
pub(crate) fn decode(params: Params<'_>, of: &[SqlType], env: &Env<'_>) -> Result<Vec<Datum>> {
    let one = |(i, (p, ty)): (usize, (pscale_wire::Param<'_>, &SqlType))| {
        let Some(v) = p.value else {
            return Ok(Datum::Null);
        };
        let kind = kind(ty.oid)?;
        let (r, shown) = match p.format {
            Format::Text => {
                let r = text(utf8(v)?, kind, env).map_err(Failure::from);
                // `log_parameter_max_length_on_error` is 0: no value is shown.
                (r, if v.is_empty() { " = ''" } else { " = '...'" })
            }
            Format::Binary => (binary(v, kind, Of::Param(i + 1), env), ""),
        };
        r.map_err(|e| {
            // `bind_param_error_callback`.
            let portal = match params.portal() {
                "" => "unnamed portal".into(),
                name => format!("portal \"{name}\""),
            };
            e.within(format!("{portal} parameter ${}{shown}", i + 1))
        })
    };
    params.iter().zip(of).enumerate().map(one).collect()
}

pub(crate) fn utf8(v: &[u8]) -> Result<&str> {
    let bad = |at: usize| {
        // `report_invalid_encoding` shows the bytes of the bad character.
        let len = char_len(v[at]).min(v.len() - at);
        let hex: Vec<String> = v[at..at + len]
            .iter()
            .map(|b| format!("0x{b:02x}"))
            .collect();
        fail(
            b"22021",
            format!(
                "invalid byte sequence for encoding \"UTF8\": {}",
                hex.join(" ")
            ),
        )
    };
    match std::str::from_utf8(v) {
        Ok(s) => match memchr::memchr(0, v) {
            None => Ok(s),
            Some(at) => bad(at),
        },
        Err(e) => bad(e.valid_up_to()),
    }
}

/// `pg_utf_mblen`.
fn char_len(first: u8) -> usize {
    match first {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

fn json(s: &str, kind: TypeKind, env: &Env<'_>) -> Result<Datum> {
    text(s, kind, env).map_err(Failure::from)
}

fn text(s: &str, kind: TypeKind, env: &Env<'_>) -> std::result::Result<Datum, ExecError> {
    cast(&Datum::Text(s.into()), ExecType::of(kind), env)
}

/// What a binary value is of, each counted from 1.
#[derive(Clone, Copy)]
pub(crate) enum Of {
    /// A parameter.
    Param(usize),
    /// An element of an array.
    Element(usize),
    /// A value that `COPY` reads.
    Copied,
}

impl Of {
    /// `22P03`: bytes past the value's end.
    pub(crate) fn too_long<T>(self) -> Result<T> {
        let message = match self {
            Of::Param(n) => format!("incorrect binary data format in bind parameter {n}"),
            Of::Element(n) => format!("improper binary format in array element {n}"),
            Of::Copied => "incorrect binary data format".to_string(),
        };
        fail(b"22P03", message)
    }
}

/// `v` as a type's receive function reads it.
pub(crate) fn binary(v: &[u8], kind: TypeKind, n: Of, env: &Env<'_>) -> Result<Datum> {
    if let Some(element) = kind.element() {
        return arrays::recv(v, element, n, env);
    }
    fn fixed<const N: usize>(v: &[u8], n: Of) -> Result<[u8; N]> {
        if v.len() < N {
            return fail(b"08P01", "insufficient data left in message");
        }
        <[u8; N]>::try_from(v).or_else(|_| n.too_long())
    }
    /// Microseconds, then `N` bytes more.
    fn pair<const N: usize>(v: &[u8], n: Of) -> Result<(i64, [u8; N])> {
        let (micros, rest) = v.split_at(v.len().min(8));
        Ok((i64::from_be_bytes(fixed(micros, n)?), fixed(rest, n)?))
    }
    fn time_of_day(t: i64) -> Result<i64> {
        match (0..=86_400_000_000).contains(&t) {
            true => Ok(t),
            false => fail(b"22008", "time out of range"),
        }
    }
    Ok(match kind {
        // `pq_getmsgbyte`'s own message.
        TypeKind::Bool | TypeKind::Char if v.is_empty() => {
            return fail(b"08P01", "no data left in message");
        }
        TypeKind::Bool => Datum::Bool(fixed::<1>(v, n)?[0] != 0),
        TypeKind::Int2 => Datum::Int2(i16::from_be_bytes(fixed(v, n)?)),
        TypeKind::Int4 => Datum::Int4(i32::from_be_bytes(fixed(v, n)?)),
        TypeKind::Int8 => Datum::Int8(i64::from_be_bytes(fixed(v, n)?)),
        TypeKind::Oid => Datum::Oid(u32::from_be_bytes(fixed(v, n)?)),
        _ if kind.is_oid() => Datum::Word(kind, u32::from_be_bytes(fixed(v, n)?).into()),
        TypeKind::Float4 => Datum::Float4(f32::from_be_bytes(fixed(v, n)?)),
        TypeKind::Uuid => Datum::Uuid(fixed(v, n)?),
        TypeKind::Bytea => Datum::Bytea(v.into()),
        TypeKind::Bit | TypeKind::Varbit => bits::recv(v, kind, n)?,
        TypeKind::Record => {
            let e = "input of anonymous composite types is not implemented";
            return fail(b"0A000", e);
        }
        TypeKind::Vector => vectors::recv(v, n)?,
        TypeKind::Tsvector | TypeKind::Tsquery => vectors::recv_search(v, kind, n, env)?,
        TypeKind::Int2Vector | TypeKind::OidVector => {
            let array = arrays::recv(v, kind.vector_element().unwrap_or(kind), n, env)?;
            let whole = matches!(&array, Datum::Array(b) if {
                let a = ArrayRef::new(b);
                a.is_some_and(|a| {
                    a.ndim() == 1 && a.dim(0).is_some_and(|d| d.lower == 0) && !a.has_nulls()
                })
            });
            match array {
                Datum::Array(b) if whole => Datum::Packed(kind, b),
                _ => return fail(b"22P03", format!("invalid {} data", kind.name())),
            }
        }
        TypeKind::AclItem => {
            let e = "no binary input function available for type aclitem";
            return fail(b"42883", e);
        }
        TypeKind::Inet | TypeKind::Cidr => nets::recv(v, kind, n)?,
        TypeKind::Macaddr | TypeKind::Macaddr8 => nets::recv_mac(v, kind, n)?,
        TypeKind::Char => Datum::Word(kind, fixed::<1>(v, n)?[0].into()),
        TypeKind::Money => Datum::Word(kind, i64::from_be_bytes(fixed(v, n)?)),
        TypeKind::Bpchar => Datum::Bpchar(utf8(v)?.into()),
        TypeKind::Name => match utf8(v)? {
            s if cut(v) == v.len() => Datum::Text(s.into()),
            _ => {
                let e = PgError::error(*b"42622", "identifier too long");
                let detail = "Identifier must be less than 64 characters.";
                return Err(e.with_detail(detail).into());
            }
        },
        TypeKind::Float8 => Datum::Float8(f64::from_be_bytes(fixed(v, n)?)),
        TypeKind::Date => {
            let d = i32::from_be_bytes(fixed(v, n)?);
            if !matches!(d, i32::MIN | i32::MAX) && !(DATE_MIN..DATE_END).contains(&d) {
                return fail(b"22008", "date out of range");
            }
            Datum::Date(d)
        }
        TypeKind::Timestamp | TypeKind::TimestampTz => {
            let t = i64::from_be_bytes(fixed(v, n)?);
            if !matches!(t, i64::MIN | i64::MAX) && !(TIME_MIN..TIME_END).contains(&t) {
                return fail(b"22008", "timestamp out of range");
            }
            match kind {
                TypeKind::Timestamp => Datum::Timestamp(t),
                _ => Datum::TimestampTz(t),
            }
        }
        TypeKind::Time => Datum::Time(time_of_day(i64::from_be_bytes(fixed(v, n)?))?),
        TypeKind::TimeTz => {
            let (micros, zone) = pair(v, n)?;
            let (micros, zone) = (time_of_day(micros)?, i32::from_be_bytes(zone));
            // `MAX_TZDISP_HOUR` is 15.
            if zone.unsigned_abs() >= 16 * 3600 {
                return fail(b"22009", "time zone displacement out of range");
            }
            Datum::TimeTz(TimeTz { micros, zone })
        }
        TypeKind::Interval => {
            let (micros, [a, b, c, d, e, f, g, h]) = pair(v, n)?;
            Datum::Interval(Interval {
                micros,
                days: i32::from_be_bytes([a, b, c, d]),
                months: i32::from_be_bytes([e, f, g, h]),
            })
        }
        TypeKind::Numeric => Datum::Numeric(numeric_recv(v, n)?),
        TypeKind::Json => json(utf8(v)?, kind, env)?,
        TypeKind::Jsonb => match v.split_first() {
            None => return fail(b"08P01", "insufficient data left in message"),
            Some((&JSONB_VERSION, text)) => json(utf8(text)?, kind, env)?,
            Some((version, _)) => {
                let message = format!("unsupported jsonb version number {version}");
                return fail(b"XX000", message);
            }
        },
        TypeKind::JsonPath => match v.split_first() {
            None => return fail(b"08P01", "insufficient data left in message"),
            Some((&JSONPATH_VERSION, text)) => json(utf8(text)?, kind, env)?,
            Some((version, _)) => {
                let message = format!("unsupported jsonpath version number: {version}");
                return fail(b"XX000", message);
            }
        },
        _ => Datum::Text(utf8(v)?.into()),
    })
}

/// `IS_VALID_DATE`: from 4714-11-24 BC to before 5874898-01-01, in days since 2000-01-01.
const DATE_MIN: i32 = -2_451_545;
const DATE_END: i32 = 2_145_031_949;
/// `IS_VALID_TIMESTAMP`: from the same day to before 294277-01-01, in microseconds.
const TIME_MIN: i64 = -211_813_488_000_000_000;
const TIME_END: i64 = 9_223_371_331_200_000_000;

/// `numeric_recv`, for as many digits as the executor's numeric holds.
fn numeric_recv(v: &[u8], n: Of) -> Result<Numeric> {
    let mut words = v.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let mut word = || match words.next() {
        Some(w) => Ok(w),
        None => Err(Failure::from(PgError::error(
            *b"08P01",
            "insufficient data left in message",
        ))),
    };
    let (count, weight, sign, scale) = (word()?, word()? as i16, word()?, word()?);
    let bad = |what: &'static str| {
        fail(
            b"22P03",
            format!("invalid {what} in external \"numeric\" value"),
        )
    };
    if !matches!(sign, 0 | 0x4000 | 0xC000 | 0xD000 | 0xF000) {
        return bad("sign");
    }
    if scale > 0x3FFF {
        return bad("scale");
    }
    let mut digits: i128 = 0;
    let too_large = || {
        let e = PgError::error(
            *b"0A000",
            "a numeric of more than 38 digits is not supported",
        );
        Failure::from(e)
    };
    for _ in 0..count {
        let d = word()?;
        if d > 9_999 {
            return bad("digit");
        }
        digits = digits
            .checked_mul(10_000)
            .and_then(|m| m.checked_add(i128::from(d)))
            .ok_or_else(too_large)?;
    }
    if v.len() != 8 + 2 * usize::from(count) {
        return n.too_long();
    }
    match sign {
        0xC000 => return Ok(Numeric::NAN),
        0xD000 => return Ok(Numeric::INFINITY),
        0xF000 => return Ok(Numeric::NEG_INFINITY),
        _ => {}
    }
    // The last group ends `4 * (count - 1 - weight)` digits after the point; the value has
    // `scale`, those past it cut off (`trunc_var`).
    let after = 4 * (i32::from(count) - 1 - i32::from(weight));
    let move_by = i32::from(scale) - after;
    let unit = 10i128.checked_pow(move_by.unsigned_abs());
    let mantissa = match (unit, move_by >= 0) {
        _ if digits == 0 => 0,
        (Some(u), true) => digits.checked_mul(u).ok_or_else(too_large)?,
        (Some(u), false) => digits / u,
        (None, true) => return Err(too_large()),
        (None, false) => 0,
    };
    if mantissa >= 10i128.pow(38) {
        return Err(too_large());
    }
    Ok(Numeric {
        mantissa: if sign == 0x4000 { -mantissa } else { mantissa },
        scale,
    })
}
