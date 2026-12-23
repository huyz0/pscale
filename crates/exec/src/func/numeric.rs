//! `numeric.c`: rounding, signs, scales and whole-number functions.

use super::kernel::{Int4, Int8, Num, Ret};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::func::{Entry, Run};
use crate::scalar::numeric::{cmp, normalize, overflow, pow10, rem, rescale, widen};
use crate::scalar::numeric_log;
use crate::scalar::ops::{division_by_zero, int_out_of_range};
use crate::types::{Datum, Numeric, TypeKind};

table! {
    1705 "abs" (x: Num) -> Num = Ok(abs(x));
    1711 "ceil" (x: Num) -> Num = Ok(whole(x, 1));
    2167 "ceiling" (x: Num) -> Num = Ok(whole(x, 1));
    1973 "div" (a: Num, b: Num) -> Num = div(a, b);
    1376 "factorial" (n: Int8) -> Num = factorial(n);
    1732 "exp" (x: Num) -> Num = numeric_log::exp(x);
    1712 "floor" (x: Num) -> Num = Ok(whole(x, -1));
    5048 "gcd" (a: Num, b: Num) -> Num = gcd(a, b);
    5049 "lcm" (a: Num, b: Num) -> Num = lcm(a, b);
    1734 "ln" (x: Num) -> Num = numeric_log::ln(x);
    1736 "log" (b: Num, x: Num) -> Num = numeric_log::log(b, x);
    1741 "log" (x: Num) -> Num = numeric_log::log(TEN, x);
    1481 "log10" (x: Num) -> Num = numeric_log::log(TEN, x);
    1728 "mod" (a: Num, b: Num) -> Num = rem(a, b);
    1738 "pow" (x: Num, y: Num) -> Num = numeric_log::power(x, y);
    2169 "power" (x: Num, y: Num) -> Num = numeric_log::power(x, y);
    1707 "round" (x: Num, n: Int4) -> Num = round(x, n);
    1708 "round" (x: Num) -> Num = round(x, 0);
    1706 "sign" (x: Num) -> Num = Ok(sign(x));
    1730 "sqrt" (x: Num) -> Num = numeric_log::sqrt(x);
    5043 "trim_scale" (x: Num) -> Num = Ok(normalize(x));
    1709 "trunc" (x: Num, n: Int4) -> Num = trunc(x, n);
    1710 "trunc" (x: Num) -> Num = trunc(x, 0);
    2170 "width_bucket" (x: Num, lo: Num, hi: Num, n: Int4) -> Int4 = width_bucket(x, lo, hi, n);
}

const TEN: Numeric = Numeric {
    mantissa: 10,
    scale: 0,
};

/// The functions that are null on some values.
pub(super) static NULLABLE: &[Entry] = &[
    Entry {
        oid: 3281,
        name: "scale",
        args: &[TypeKind::Numeric],
        ret: TypeKind::Int4,
        stable: false,
        run: Run::Row(|args, _| Ok(scale(args, |x| x))),
    },
    Entry {
        oid: 5042,
        name: "min_scale",
        args: &[TypeKind::Numeric],
        ret: TypeKind::Int4,
        stable: false,
        run: Run::Row(|args, _| Ok(scale(args, normalize))),
    },
];

fn scale(args: &[Datum], f: impl Fn(Numeric) -> Numeric) -> Datum {
    match args {
        [Datum::Numeric(x)] if !x.is_special() => Int4::datum(f(*x).scale.into()),
        _ => Datum::Null,
    }
}

fn number(mantissa: i128, scale: u16) -> Numeric {
    Numeric { mantissa, scale }
}

pub(crate) fn abs(x: Numeric) -> Numeric {
    number(x.mantissa.abs(), x.scale)
}

fn sign(x: Numeric) -> Numeric {
    if x.is_nan() {
        return x;
    }
    number(x.mantissa.signum(), 0)
}

/// `x` without its fraction, moved one in the direction `up` if that is
/// where the fraction pointed.
pub(crate) fn whole(x: Numeric, up: i128) -> Numeric {
    if x.is_special() || x.scale == 0 {
        return x;
    }
    let Ok(d) = pow10(x.scale.into()) else {
        let away = x.mantissa != 0 && x.mantissa.signum() == up;
        return number(if away { up } else { 0 }, 0);
    };
    let away = x.mantissa % d != 0 && x.mantissa.signum() == up;
    number(x.mantissa / d + if away { up } else { 0 }, 0)
}

/// The most digits after the point `round` and `trunc` give.
const MAX_SCALE: i32 = 16_383;

/// `round(x, n)`, half away from zero; a negative `n` counts digits before
/// the point.
fn round(x: Numeric, n: i32) -> Result<Numeric> {
    match cut(x, n) {
        Some((kept, rest, unit)) => {
            let up = rest.unsigned_abs() >= unit.unsigned_abs().div_ceil(2);
            zeros(kept + if up { x.mantissa.signum() } else { 0 }, n)
        }
        None if n >= 0 && !x.is_special() => pad(x, n),
        None if x.is_special() => Ok(x),
        None => Ok(number(0, 0)),
    }
}

fn trunc(x: Numeric, n: i32) -> Result<Numeric> {
    match cut(x, n) {
        Some((kept, ..)) => zeros(kept, n),
        None if n >= 0 && !x.is_special() => pad(x, n),
        None if x.is_special() => Ok(x),
        None => Ok(number(0, 0)),
    }
}

/// `x` cut after `n` digits: what is kept, what is cut and the unit of the
/// last digit kept. `None` where nothing is cut or everything and more.
fn cut(x: Numeric, n: i32) -> Option<(i128, i128, i128)> {
    let drop = i32::from(x.scale).checked_sub(n)?;
    if x.is_special() || drop <= 0 {
        return None;
    }
    let unit = pow10(drop as u32).ok()?;
    Some((x.mantissa / unit, x.mantissa % unit, unit))
}

/// `kept` digits up to the `n`th, with zeros up to the point.
fn zeros(kept: i128, n: i32) -> Result<Numeric> {
    if n >= 0 {
        return Ok(number(kept, n as u16));
    }
    let zeros = pow10(n.unsigned_abs())?;
    let whole = kept.checked_mul(zeros).ok_or_else(overflow)?;
    Ok(number(whole, 0))
}

/// Zeros after `x`, up to the `n`th digit.
fn pad(x: Numeric, n: i32) -> Result<Numeric> {
    let n = n.min(MAX_SCALE) as u16;
    if n < x.scale {
        // Fewer than a unit of the last digit there is.
        return Ok(number(0, n));
    }
    rescale(x, n)
}

/// `div`: the quotient without its fraction.
pub(super) fn div(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_nan() || b.is_nan() {
        return Ok(Numeric::NAN);
    }
    if a.is_special() && b.is_special() {
        return Ok(Numeric::NAN);
    }
    if b.mantissa == 0 && !b.is_special() {
        return Err(division_by_zero());
    }
    if b.is_special() {
        return Ok(number(0, 0));
    }
    if a.is_special() {
        return Ok(if (a.mantissa > 0) == (b.mantissa > 0) {
            Numeric::INFINITY
        } else {
            Numeric::NEG_INFINITY
        });
    }
    let (a, b, _) = aligned(a, b)?;
    Ok(number(a / b, 0))
}

/// Both at the larger of their scales, and that scale.
fn aligned(a: Numeric, b: Numeric) -> Result<(i128, i128, u16)> {
    let scale = a.scale.max(b.scale);
    Ok((widen(a, scale)?, widen(b, scale)?, scale))
}

fn common_divisor(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn gcd(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_special() || b.is_special() {
        return Ok(Numeric::NAN);
    }
    let (a, b, scale) = aligned(a, b)?;
    let d = common_divisor(a.unsigned_abs(), b.unsigned_abs());
    Ok(number(d as i128, scale))
}

fn lcm(a: Numeric, b: Numeric) -> Result<Numeric> {
    if a.is_special() || b.is_special() {
        return Ok(Numeric::NAN);
    }
    let (a, b, scale) = aligned(a, b)?;
    if a == 0 || b == 0 {
        return Ok(number(0, scale));
    }
    let d = common_divisor(a.unsigned_abs(), b.unsigned_abs()) as i128;
    let m = (a / d).checked_mul(b).and_then(i128::checked_abs);
    Ok(number(m.ok_or_else(overflow)?, scale))
}

fn factorial(n: i64) -> Result<Numeric> {
    if n < 0 {
        return Err(ExecError::new(
            SqlState::NumericValueOutOfRange,
            "factorial of a negative number is undefined",
        ));
    }
    (2..=i128::from(n))
        .try_fold(1i128, i128::checked_mul)
        .map(|m| number(m, 0))
        .ok_or_else(overflow)
}

fn width_bucket(x: Numeric, lo: Numeric, hi: Numeric, n: i32) -> Result<i32> {
    let bad = |m| ExecError::new(SqlState::InvalidArgumentForWidthBucket, m);
    if n <= 0 {
        return Err(bad("count must be greater than zero"));
    }
    if x.is_nan() || lo.is_nan() || hi.is_nan() {
        return Err(bad("operand, lower bound, and upper bound cannot be NaN"));
    }
    if lo.is_special() || hi.is_special() {
        return Err(bad("lower and upper bounds must be finite"));
    }
    let order = cmp(lo, hi);
    if order.is_eq() {
        return Err(bad("lower bound cannot equal upper bound"));
    }
    if cmp(x, lo) == order {
        return Ok(0);
    }
    if cmp(x, hi) != order {
        return n
            .checked_add(1)
            .ok_or_else(|| int_out_of_range(TypeKind::Int4));
    }
    let scale = x.scale.max(lo.scale).max(hi.scale);
    let (x, lo, hi) = (widen(x, scale)?, widen(lo, scale)?, widen(hi, scale)?);
    let part = x.abs_diff(lo);
    let all = hi.abs_diff(lo);
    // `part * n / all`, a bit of `n` at a time so that it cannot overflow.
    let (mut quotient, mut left) = (0i32, 0u128);
    for bit in (0..31).rev() {
        quotient *= 2;
        for add in [left, if n >> bit & 1 == 1 { part } else { 0 }] {
            // Both are below `all`, so one subtraction is enough.
            if left >= all - add {
                left -= all - add;
                quotient += 1;
            } else {
                left += add;
            }
        }
    }
    Ok(quotient + 1)
}
