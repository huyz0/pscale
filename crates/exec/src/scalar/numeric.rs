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

pub(super) fn checked_scale(scale: i32) -> Result<u16> {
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

pub(crate) fn pow10(n: u32) -> Result<i128> {
    10i128.checked_pow(n).ok_or_else(overflow)
}

/// The mantissa rescaled to `scale`, which is at least the current one.
pub(crate) fn widen(n: Numeric, scale: u16) -> Result<i128> {
    debug_assert!(scale >= n.scale);
    if n.mantissa == 0 || scale == n.scale {
        return Ok(n.mantissa);
    }
    n.mantissa
        .checked_mul(pow10(u32::from(scale - n.scale))?)
        .ok_or_else(overflow)
}

/// Divides rounding half away from zero, as `round_var` does.
pub(super) fn div_round(a: i128, b: i128) -> i128 {
    let q = a / b;
    let r = a % b;
    if r.unsigned_abs() * 2 >= b.unsigned_abs() {
        if (a < 0) == (b < 0) { q + 1 } else { q - 1 }
    } else {
        q
    }
}

/// The multiple of `unit`, a power of ten, that is nearest to `n`.
pub(crate) fn rounded_to(n: Numeric, unit: i128) -> Result<Numeric> {
    let whole = pow10(n.scale.into()).ok().and_then(|p| p.checked_mul(unit));
    // A larger one is more than twice any mantissa.
    let mantissa = whole.map_or(0, |w| div_round(n.mantissa, w));
    let mantissa = mantissa.checked_mul(unit).ok_or_else(overflow)?;
    Ok(Numeric { mantissa, scale: 0 })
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
        .filter(|m| *m != i128::MIN)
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
    let m = a
        .mantissa
        .checked_mul(b.mantissa)
        .filter(|m| *m != i128::MIN)
        .ok_or_else(overflow)?;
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
        q + if r.abs() >= d - r.abs() {
            m.signum()
        } else {
            0
        }
    };
    Ok(Numeric {
        mantissa,
        scale: DSCALE_MAX as u16,
    })
}

/// The base-10000 weight of the first nonzero digit group of
/// `m / 10^scale` and that group, as `select_div_scale` reads them;
/// `(0, 0)` for zero.
fn weight_and_first_digit((m, scale): (u128, i32)) -> (i32, u128) {
    if m == 0 {
        return (0, 0);
    }
    let digits = m.ilog10() as i32 + 1;
    // Decimal exponent of the leading digit.
    let e10 = digits - 1 - scale;
    let weight = e10.div_euclid(4);
    // The group's value: |n| / 10000^weight, truncated.
    let shift = 4 * weight + scale;
    let group = if shift >= 0 {
        m / 10u128.pow(shift as u32)
    } else {
        m * 10u128.pow((-shift) as u32)
    };
    (weight, group % 10_000)
}

/// The result scale of `a / b` (`select_div_scale`).
pub fn div_scale(a: Numeric, b: Numeric) -> i32 {
    let parts = |n: Numeric| (n.mantissa.unsigned_abs(), i32::from(n.scale));
    div_scale_of(parts(a), parts(b), a.scale.max(b.scale).into())
}

/// [`div_scale`] of `m / 10^scale` pairs whose first digits count alone;
/// `least` is the larger of the operands' scales.
pub(crate) fn div_scale_of(a: (u128, i32), b: (u128, i32), least: i32) -> i32 {
    let (w1, d1) = weight_and_first_digit(a);
    let (w2, d2) = weight_and_first_digit(b);
    let mut qweight = w1 - w2;
    if d1 <= d2 {
        qweight -= 1;
    }
    (MIN_SIG_DIGITS - qweight * 4)
        .max(least)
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
    let mantissa = if shift >= 0 {
        long_div(a.mantissa, b.mantissa, shift as u32)?
    } else {
        // `a` has more digits after the point than the clamped result
        // scale keeps: a.m / (b.m * 10^-shift), rounded. A divisor past
        // `u128` is more than twice any `a.m`, so the quotient rounds to 0.
        let den = 10u128
            .checked_pow(shift.unsigned_abs())
            .and_then(|p| p.checked_mul(b.mantissa.unsigned_abs()));
        match den {
            None => 0,
            Some(den) => {
                let n = a.mantissa.unsigned_abs();
                let q = (n / den + u128::from(n % den >= den - n % den)) as i128;
                if (a.mantissa < 0) != (b.mantissa < 0) {
                    -q
                } else {
                    q
                }
            }
        }
    };
    Ok(Numeric {
        mantissa,
        scale: u16::try_from(rscale).map_err(|_| overflow())?,
    })
}

/// `n * 10^shift / d` rounded half away from zero, one decimal digit at a
/// time, so only the quotient must fit: `n * 10^shift` may not.
fn long_div(n: i128, d: i128, shift: u32) -> Result<i128> {
    let neg = (n < 0) != (d < 0);
    let (n, d) = (n.unsigned_abs(), d.unsigned_abs());
    let limit = 10u128.pow(MAX_DIGITS);
    let (mut q, mut r) = (n / d, n % d);
    for _ in 0..shift {
        let digit;
        (digit, r) = times_ten(r, d);
        q = q
            .checked_mul(10)
            .and_then(|x| x.checked_add(digit))
            .ok_or_else(overflow)?;
        if q >= limit {
            return Err(overflow());
        }
    }
    if r >= d - r {
        q += 1;
    }
    if q >= limit {
        return Err(overflow());
    }
    let q = q as i128;
    Ok(if neg { -q } else { q })
}

/// `(10 r / d, 10 r % d)` for `r < d`. `10 r` overflows u128 once `d`
/// passes 3.4e37; then ten additions, each below `2 d`, give the same.
fn times_ten(r: u128, d: u128) -> (u128, u128) {
    if let Some(wide) = r.checked_mul(10) {
        return (wide / d, wide % d);
    }
    let (mut digit, mut acc) = (0, 0u128);
    for _ in 0..10 {
        acc += r;
        if acc >= d {
            acc -= d;
            digit += 1;
        }
    }
    (digit, acc)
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
    // Of more digits than there are, none is left.
    let mantissa = match u32::from(n.scale - scale) {
        d @ 0..=38 => div_round(n.mantissa, pow10(d)?),
        _ => 0,
    };
    Ok(Numeric { mantissa, scale })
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
        return Err(field_overflow(format!(
            "A field with precision {precision}, scale {scale} cannot hold an infinite value."
        )));
    }
    // In units of its last digit a value has at most `precision` digits, also where the scale is
    // larger and the first of them come after zeros. One too long for a mantissa has more.
    let limit = 10u128.pow(precision as u32);
    match rescale(n, scale as u16) {
        Ok(r) if r.mantissa.unsigned_abs() < limit => Ok(r),
        _ => {
            let bound = match precision - scale {
                0 => "1".to_string(),
                digits => format!("10^{digits}"),
            };
            Err(field_overflow(format!(
                "A field with precision {precision}, scale {scale} must round to an absolute value less than {bound}."
            )))
        }
    }
}

fn field_overflow(detail: String) -> ExecError {
    ExecError::new(SqlState::NumericValueOutOfRange, "numeric field overflow").with_detail(detail)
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
        // The side of the smaller scale does not fit at the other's, which is as it was: it is
        // the larger in magnitude, and its sign decides.
        (Err(_), _) => a.mantissa.cmp(&0),
        (_, Err(_)) => 0.cmp(&b.mantissa),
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
    // Two exact doubles, so one division rounds once.
    if n.mantissa.unsigned_abs() < 1 << 53
        && let Some(ten) = TENS.get(usize::from(n.scale))
    {
        return n.mantissa as f64 / ten;
    }
    n.to_string().parse().unwrap_or(f64::NAN)
}

/// The powers of ten that are exact as a double.
const TENS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// `numeric_float4`: the value's text read as `real`.
pub fn to_f32(n: Numeric) -> Result<f32> {
    if n.is_special() {
        return Ok(to_f64(n) as f32);
    }
    if n.mantissa.unsigned_abs() < 1 << 24 && n.scale <= 10 {
        return Ok(n.mantissa as f32 / TENS[usize::from(n.scale)] as f32);
    }
    super::text::parse_float4(&n.to_string())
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
    from_float(v, 15)
}

/// `float4_numeric`: as [`from_f64`] with 6 digits.
pub fn from_f32(v: f32) -> Result<Numeric> {
    from_float(v.into(), 6)
}

fn from_float(v: f64, digits: usize) -> Result<Numeric> {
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
    // Scientific form with one digit before the point; `%g` then drops
    // trailing zeros, which `normalize` does by taking the shortest scale.
    let s = format!("{v:.*e}", digits - 1);
    Ok(normalize(parse(&s)?))
}

pub use super::numeric_in::parse;
