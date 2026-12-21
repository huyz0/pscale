//! `numeric` arithmetic over `i128` with Postgres's scale rules
//! (`numeric.c`): sums keep the larger scale, products add scales,
//! quotients take `select_div_scale`, rounding is half away from zero;
//! `NaN` and the infinities follow Postgres 14's rules.

use std::cmp::Ordering;

use crate::error::{ExecError, Result, SqlState};
use crate::types::Numeric;

/// `NUMERIC_MIN_SIG_DIGITS`: a quotient has at least this many significant digits.
const MIN_SIG_DIGITS: i32 = 16;
/// `NUMERIC_MAX_DISPLAY_SCALE`.
const MAX_DISPLAY_SCALE: i32 = 1000;
/// Digits an `i128` always holds.
const MAX_DIGITS: u32 = 38;

/// Postgres's largest display scale (`NUMERIC_DSCALE_MAX`); a larger one
/// is `22003`, and it stays clear of `Numeric::SPECIAL`.
const DSCALE_MAX: i32 = 0x3FFF;

fn checked_scale(scale: i32) -> Result<u16> {
    if !(0..=DSCALE_MAX).contains(&scale) {
        return Err(overflow());
    }
    Ok(scale as u16)
}

pub(crate) fn overflow() -> ExecError {
    ExecError::new(
        SqlState::NumericValueOutOfRange,
        "value overflows numeric format",
    )
}

fn pow10(n: u32) -> Result<i128> {
    10i128.checked_pow(n).ok_or_else(overflow)
}

/// The mantissa rescaled to `scale`, which is at least the current one.
fn widen(n: Numeric, scale: u16) -> Result<i128> {
    debug_assert!(scale >= n.scale);
    n.mantissa
        .checked_mul(pow10(u32::from(scale - n.scale))?)
        .ok_or_else(overflow)
}

/// Divides rounding half away from zero, as `round_var` does.
fn div_round(a: i128, b: i128) -> i128 {
    let q = a / b;
    let r = a % b;
    if r.unsigned_abs() * 2 >= b.unsigned_abs() {
        if (a < 0) == (b < 0) { q + 1 } else { q - 1 }
    } else {
        q
    }
}

/// The sign of a value: -1, 0 or 1 (`NaN` reads 0; callers test it first).
fn sign(n: Numeric) -> i128 {
    n.mantissa.signum()
}

/// `a + b`.
pub fn add(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_special() || b.is_special() {
        return Ok(match (a.is_special(), b.is_special()) {
            _ if a.is_nan() || b.is_nan() => Numeric::NAN,
            // Infinity + -Infinity.
            (true, true) if a.mantissa != b.mantissa => Numeric::NAN,
            (true, _) => a,
            _ => b,
        });
    }
    let scale = a.scale.max(b.scale);
    let m = widen(a, scale)?
        .checked_add(widen(b, scale)?)
        .ok_or_else(overflow)?;
    Ok(Numeric { mantissa: m, scale })
}

/// `a - b`.
pub fn sub(a: Numeric, b: Numeric) -> Result<Numeric> {
    if b.is_special() {
        return add(
            a,
            Numeric {
                mantissa: -b.mantissa,
                scale: b.scale,
            },
        );
    }
    add(
        a,
        Numeric {
            mantissa: b.mantissa.checked_neg().ok_or_else(overflow)?,
            scale: b.scale,
        },
    )
}

/// `a * b`: the scales add.
pub fn mul(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_special() || b.is_special() {
        if a.is_nan() || b.is_nan() {
            return Ok(Numeric::NAN);
        }
        // Infinity times zero is NaN; otherwise the signs multiply.
        let s = sign(a) * sign(b);
        return Ok(if s == 0 {
            Numeric::NAN
        } else {
            Numeric {
                mantissa: s,
                scale: Numeric::SPECIAL,
            }
        });
    }
    let m = a.mantissa.checked_mul(b.mantissa).ok_or_else(overflow)?;
    let scale = i32::from(a.scale) + i32::from(b.scale);
    // Postgres caps the product's scale at its largest display scale and
    // rounds the rest away (half away from zero), as `numeric_mul` does.
    let excess = scale - DSCALE_MAX;
    if excess <= 0 {
        return Ok(Numeric {
            mantissa: m,
            scale: scale as u16,
        });
    }
    let mantissa = if excess > 38 {
        0
    } else {
        let d = 10i128.pow(excess as u32);
        let (q, r) = (m / d, m % d);
        q + if r.abs() * 2 >= d { m.signum() } else { 0 }
    };
    Ok(Numeric {
        mantissa,
        scale: DSCALE_MAX as u16,
    })
}

/// The base-10000 weight of the first nonzero digit group and that group,
/// as `select_div_scale` reads them; `(0, 0)` for zero.
fn weight_and_first_digit(n: Numeric) -> (i32, i128) {
    let m = n.mantissa.unsigned_abs();
    if m == 0 {
        return (0, 0);
    }
    let digits = m.ilog10() as i32 + 1;
    // Decimal exponent of the leading digit.
    let e10 = digits - 1 - i32::from(n.scale);
    let weight = e10.div_euclid(4);
    // The group's value: |n| / 10000^weight, truncated.
    let shift = 4 * weight + i32::from(n.scale);
    let group = if shift >= 0 {
        m / 10u128.pow(shift as u32)
    } else {
        m * 10u128.pow((-shift) as u32)
    };
    (weight, (group % 10_000) as i128)
}

/// The result scale of `a / b` (`select_div_scale`).
pub fn div_scale(a: Numeric, b: Numeric) -> i32 {
    let (w1, d1) = weight_and_first_digit(a);
    let (w2, d2) = weight_and_first_digit(b);
    let mut qweight = w1 - w2;
    if d1 <= d2 {
        qweight -= 1;
    }
    (MIN_SIG_DIGITS - qweight * 4)
        .max(i32::from(a.scale))
        .max(i32::from(b.scale))
        .clamp(0, MAX_DISPLAY_SCALE)
}

/// `a / b` at Postgres's scale, rounded; `22012` when `b` is zero.
pub fn div(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_nan() || b.is_nan() {
        return Ok(Numeric::NAN);
    }
    if b.mantissa == 0 {
        return Err(ExecError::new(SqlState::DivisionByZero, "division by zero"));
    }
    if a.is_special() {
        // Infinity / Infinity is NaN; Infinity / finite keeps the signs.
        return Ok(if b.is_special() {
            Numeric::NAN
        } else {
            Numeric {
                mantissa: sign(a) * sign(b),
                scale: Numeric::SPECIAL,
            }
        });
    }
    if b.is_special() {
        return Ok(Numeric::from_i64(0));
    }
    let rscale = div_scale(a, b);
    // a/b at rscale = a.m * 10^(rscale - a.s + b.s) / b.m.
    let shift = rscale - i32::from(a.scale) + i32::from(b.scale);
    let (num, den) = if shift >= 0 {
        (
            a.mantissa
                .checked_mul(pow10(shift as u32)?)
                .ok_or_else(overflow)?,
            b.mantissa,
        )
    } else {
        (
            a.mantissa,
            b.mantissa
                .checked_mul(pow10((-shift) as u32)?)
                .ok_or_else(overflow)?,
        )
    };
    Ok(Numeric {
        mantissa: div_round(num, den),
        scale: u16::try_from(rscale).map_err(|_| overflow())?,
    })
}

/// `a % b`: the sign of `a`, scale the larger; `22012` when `b` is zero.
pub fn rem(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_nan() || b.is_nan() {
        return Ok(Numeric::NAN);
    }
    if b.mantissa == 0 {
        return Err(ExecError::new(SqlState::DivisionByZero, "division by zero"));
    }
    if a.is_special() {
        return Ok(Numeric::NAN);
    }
    if b.is_special() {
        return Ok(a);
    }
    let scale = a.scale.max(b.scale);
    Ok(Numeric {
        mantissa: widen(a, scale)? % widen(b, scale)?,
        scale,
    })
}

/// Rounds (half away from zero) or pads to `scale` digits after the point.
pub fn rescale(n: Numeric, scale: u16) -> Result<Numeric> {
    if n.is_special() {
        return Ok(n);
    }
    if scale >= n.scale {
        return Ok(Numeric {
            mantissa: widen(n, scale)?,
            scale,
        });
    }
    let d = pow10(u32::from(n.scale - scale))?;
    Ok(Numeric {
        mantissa: div_round(n.mantissa, d),
        scale,
    })
}

/// Applies `numeric(precision, scale)`: rounds to `scale`, then `22003`
/// when the integer part has more than `precision - scale` digits.
pub fn apply_typmod(n: Numeric, precision: i32, scale: i32) -> Result<Numeric> {
    if !(0..=i32::from(u16::MAX)).contains(&scale) || precision > MAX_DIGITS as i32 {
        return Err(ExecError::unsupported(format!(
            "numeric({precision},{scale})"
        )));
    }
    if n.is_special() {
        if n.is_nan() {
            return Ok(n);
        }
        return Err(ExecError::new(
            SqlState::NumericValueOutOfRange,
            "numeric field overflow",
        ));
    }
    let r = rescale(n, scale as u16)?;
    let int_digits = {
        let int = r.mantissa.unsigned_abs() / 10u128.pow(scale as u32);
        if int == 0 { 0 } else { int.ilog10() as i32 + 1 }
    };
    if int_digits > precision - scale {
        return Err(ExecError::new(
            SqlState::NumericValueOutOfRange,
            "numeric field overflow",
        ));
    }
    Ok(r)
}

/// Total order by value: `1.0 = 1.00`; `-Infinity` below every number,
/// `Infinity` above, `NaN` above that and equal to itself.
pub fn cmp(a: Numeric, b: Numeric) -> Ordering {
    let rank = |n: Numeric| match (n.is_special(), n.mantissa) {
        (false, _) => 1,
        (true, -1) => 0,
        (true, 1) => 2,
        _ => 3,
    };
    if a.is_special() || b.is_special() {
        return rank(a).cmp(&rank(b));
    }
    let scale = a.scale.max(b.scale);
    match (widen(a, scale), widen(b, scale)) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        // A side too large to widen is the larger in magnitude.
        _ => {
            let fa = to_f64(a);
            let fb = to_f64(b);
            fa.partial_cmp(&fb).unwrap_or(Ordering::Equal)
        }
    }
}

/// The value with trailing zeros of its scale removed, so that equal values
/// hash and group alike.
pub fn normalize(n: Numeric) -> Numeric {
    if n.is_special() {
        return n;
    }
    let mut m = n.mantissa;
    let mut s = n.scale;
    while s > 0 && m % 10 == 0 {
        m /= 10;
        s -= 1;
    }
    Numeric {
        mantissa: m,
        scale: s,
    }
}

/// The nearest `double precision`, as `numeric_float8` (through text) gives.
pub fn to_f64(n: Numeric) -> f64 {
    if n.is_special() {
        return match n.mantissa {
            0 => f64::NAN,
            m if m > 0 => f64::INFINITY,
            _ => f64::NEG_INFINITY,
        };
    }
    n.to_string().parse().unwrap_or(f64::NAN)
}

/// Rounds to an integer (half away from zero), as `numeric_int8` does:
/// `0A000` for `NaN` and infinities, `None` past `i64`.
pub fn to_i64(n: Numeric, type_name: &str) -> Result<Option<i64>> {
    if n.is_special() {
        let what = if n.is_nan() { "NaN" } else { "infinity" };
        return Err(ExecError::new(
            SqlState::FeatureNotSupported,
            format!("cannot convert {what} to {type_name}"),
        ));
    }
    let r = rescale(n, 0)?;
    Ok(i64::try_from(r.mantissa).ok())
}

/// `float8_numeric`: the value printed with 15 significant digits (`%.15g`),
/// then read as numeric; `NaN` and the infinities carry over.
pub fn from_f64(v: f64) -> Result<Numeric> {
    if v.is_nan() {
        return Ok(Numeric::NAN);
    }
    if v.is_infinite() {
        return Ok(if v > 0.0 {
            Numeric::INFINITY
        } else {
            Numeric::NEG_INFINITY
        });
    }
    // `{:.14e}` is 15 significant digits in scientific form; `%g` then
    // drops trailing zeros, which `parse` does by taking the shortest scale.
    let s = format!("{v:.14e}");
    let n = parse(&s)?;
    Ok(normalize(n))
}

/// Parses `numeric_in`'s decimal syntax: optional sign, digits with an
/// optional point, an optional exponent, surrounding whitespace.
pub fn parse(s: &str) -> Result<Numeric> {
    let bad = || {
        ExecError::new(
            SqlState::InvalidTextRepresentation,
            format!("invalid input syntax for type numeric: \"{s}\""),
        )
    };
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    match body.to_ascii_lowercase().as_str() {
        "nan" if t.len() == body.len() => return Ok(Numeric::NAN),
        "infinity" | "inf" => {
            return Ok(if neg {
                Numeric::NEG_INFINITY
            } else {
                Numeric::INFINITY
            });
        }
        _ => {}
    }
    let (mant, exp) = match body.find(['e', 'E']) {
        Some(i) => {
            // Underscores between digits, as in the mantissa; an exponent
            // too large for any numeric saturates and overflows below.
            let t = &body[i + 1..];
            let (eneg, digits) = match t.as_bytes().first() {
                Some(b'-') => (true, &t[1..]),
                Some(b'+') => (false, &t[1..]),
                _ => (false, t),
            };
            let d = digits.as_bytes();
            let ok = !d.is_empty()
                && d.iter().enumerate().all(|(k, &c)| {
                    c.is_ascii_digit()
                        || (c == b'_'
                            && k > 0
                            && d[k - 1].is_ascii_digit()
                            && d.get(k + 1).is_some_and(u8::is_ascii_digit))
                });
            if !ok {
                return Err(bad());
            }
            let mag = d.iter().filter(|c| c.is_ascii_digit()).fold(0i32, |a, &c| {
                (a.saturating_mul(10))
                    .saturating_add(i32::from(c - b'0'))
                    .min(1_000_000)
            });
            let e = if eneg { -mag } else { mag };
            (&body[..i], e)
        }
        None => (body, 0),
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], &mant[i + 1..]),
        None => (mant, ""),
    };
    // An underscore only between two digits, as `numeric_in` allows.
    let digits_ok = |p: &str| {
        let b = p.as_bytes();
        b.iter().enumerate().all(|(i, &c)| {
            c.is_ascii_digit()
                || (c == b'_'
                    && i > 0
                    && b[i - 1].is_ascii_digit()
                    && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        })
    };
    if (int.is_empty() && frac.is_empty()) || !digits_ok(int) || !digits_ok(frac) {
        return Err(bad());
    }
    let mut m: i128 = 0;
    for b in int.bytes().chain(frac.bytes()).filter(|b| *b != b'_') {
        m = m
            .checked_mul(10)
            .and_then(|m| m.checked_add(i128::from(b - b'0')))
            .ok_or_else(overflow)?;
    }
    if m == 0 && exp > 0 {
        // Zero with any positive exponent is plain zero (scale cannot go
        // below 0), however large the exponent.
        return Ok(Numeric {
            mantissa: 0,
            scale: (frac.bytes().filter(|b| *b != b'_').count() as i32 - exp).max(0) as u16,
        });
    }
    let frac_len = frac.bytes().filter(|b| *b != b'_').count() as i32;
    let scale = frac_len - exp;
    let n = if scale >= 0 {
        Numeric {
            mantissa: m,
            scale: checked_scale(scale)?,
        }
    } else {
        Numeric {
            mantissa: m
                .checked_mul(pow10((-scale) as u32)?)
                .ok_or_else(overflow)?,
            scale: 0,
        }
    };
    Ok(Numeric {
        mantissa: if neg { -n.mantissa } else { n.mantissa },
        scale: n.scale,
    })
}
