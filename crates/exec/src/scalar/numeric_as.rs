//! `numeric` to and from the other types of numbers.

use super::numeric::{checked_scale, overflow, pow10, rescale};
use crate::error::{ExecError, Result, SqlState};
use crate::types::Numeric;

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
    let (m, exp) = pscale_float::rounded(v, digits);
    let m = i128::from(m);
    Ok(match u32::try_from(exp) {
        Ok(zeros) => Numeric {
            mantissa: m.checked_mul(pow10(zeros)?).ok_or_else(overflow)?,
            scale: 0,
        },
        Err(_) => Numeric {
            mantissa: m,
            scale: checked_scale(-exp)?,
        },
    })
}
