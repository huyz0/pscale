//! Roots, powers and logarithms of `numeric` (`numeric.c`): the scale of a
//! result is chosen as Postgres chooses it, and its digits are the nearest
//! to the exact value, as Postgres's are but for a value within some 1e-8
//! of the middle between two.

use std::f64::consts::LN_10;

use super::fixed::Fixed;
use super::numeric::{cmp, overflow, sub, to_f64};
use super::wide::Wide;
use crate::error::{ExecError, Result, SqlState};
use crate::types::Numeric;

/// `NUMERIC_MIN_SIG_DIGITS`.
const MIN_SIG_DIGITS: i32 = 16;
/// `NUMERIC_MAX_DISPLAY_SCALE`.
const MAX_DISPLAY_SCALE: i32 = 1000;
/// `NUMERIC_MAX_RESULT_SCALE`.
const MAX_RESULT_SCALE: f64 = 2000.0;
/// `log10(e)`, with the digits Postgres writes.
#[allow(clippy::approx_constant, reason = "a scale must come out as there")]
const LOG10_E: f64 = 0.434294481903252;

const ZERO: Numeric = Numeric {
    mantissa: 0,
    scale: 0,
};
const ONE: Numeric = Numeric {
    mantissa: 1,
    scale: 0,
};

fn refused(state: SqlState, message: &str) -> ExecError {
    ExecError::new(state, message)
}

fn bad_power(message: &str) -> ExecError {
    refused(SqlState::InvalidArgumentForPowerFunction, message)
}

fn bad_log(message: &str) -> ExecError {
    refused(SqlState::InvalidArgumentForLog, message)
}

/// The scale of a result whose first digit stands at `10^weight`, of
/// arguments with these scales.
fn scale(weight: i32, args: &[Numeric]) -> i32 {
    let least = args.iter().map(|a| a.scale.into()).max().unwrap_or(0);
    (MIN_SIG_DIGITS - weight)
        .max(least)
        .clamp(0, MAX_DISPLAY_SCALE)
}

fn number(digits: Option<u128>, negative: bool, scale: i32) -> Result<Numeric> {
    let digits = digits.and_then(|d| i128::try_from(d).ok());
    let mantissa = digits.ok_or_else(overflow)?;
    Ok(Numeric {
        mantissa: if negative { -mantissa } else { mantissa },
        scale: scale as u16,
    })
}

/// How many digits follow the first one, and the power of ten it stands at;
/// `None` for zero.
fn top_digit(n: Numeric) -> Option<(u32, i32)> {
    let digits = n.mantissa.unsigned_abs();
    let log = match u64::try_from(digits) {
        Ok(small) => small.checked_ilog10()?,
        Err(_) => digits.ilog10(),
    };
    Some((log, log as i32 - i32::from(n.scale)))
}

/// A value as Postgres stores it: groups of four decimal digits, the first
/// worth `10000^weight`. The first four groups, and how many there are.
struct Groups {
    first: [u16; 4],
    weight: i32,
    count: usize,
}

impl Groups {
    fn of(n: Numeric) -> Groups {
        let mut rest = n.mantissa.unsigned_abs();
        let mut g = Groups {
            first: [0; 4],
            weight: 0,
            count: 0,
        };
        let Some((log, top)) = top_digit(n) else {
            return g;
        };
        g.weight = top.div_euclid(4);
        // The digits left, and those that end the next group.
        let (mut left, mut take) = (log + 1, top.rem_euclid(4) as u32 + 1);
        while rest > 0 {
            let (group, end) = if left > take {
                let unit = 10u128.pow(left - take);
                (rest / unit, rest % unit)
            } else {
                (rest * 10u128.pow(take - left), 0)
            };
            if let Some(slot) = g.first.get_mut(g.count) {
                *slot = group as u16;
            }
            g.count += 1;
            (rest, left, take) = (end, left.saturating_sub(take), 4);
        }
        g
    }
}

/// `estimate_ln_dweight`: where the first digit of a logarithm stands.
fn ln_weight(n: Numeric) -> i32 {
    if n.mantissa <= 0 {
        return 0;
    }
    let tenths = |mantissa| Numeric { mantissa, scale: 1 };
    if cmp(n, tenths(9)).is_ge() && cmp(n, tenths(11)).is_le() {
        let Ok(off) = sub(n, ONE) else { return 0 };
        let log = off.mantissa.unsigned_abs().checked_ilog10();
        return log.map_or(0, |l| l as i32 - i32::from(off.scale));
    }
    let g = Groups::of(n);
    let (mut digits, mut weight) = (f64::from(g.first[0]), g.weight * 4);
    if g.count > 1 {
        digits = digits * 10_000.0 + f64::from(g.first[1]);
        weight -= 4;
    }
    (digits.ln() + f64::from(weight) * LN_10).abs().log10() as i32
}

fn positive(n: Numeric) -> Result<u128> {
    match n.mantissa {
        0 => Err(bad_log("cannot take logarithm of zero")),
        m if m < 0 => Err(bad_log("cannot take logarithm of a negative number")),
        m => Ok(m.unsigned_abs()),
    }
}

pub(crate) fn sqrt(n: Numeric) -> Result<Numeric> {
    if n.mantissa < 0 {
        return Err(bad_power("cannot take square root of a negative number"));
    }
    if n.is_special() {
        return Ok(n);
    }
    let weight = top_digit(n).map_or(0, |(_, top)| top.div_euclid(4)) * 2 + 1;
    let scale = scale(weight, &[n]);
    // The root of `mantissa * 10^(2 scale - its own)` has the scale wanted.
    let up = 2 * scale - i32::from(n.scale);
    let digits = n.mantissa.unsigned_abs();
    let Ok(up) = u32::try_from(up) else {
        // Four times the square, whose root is twice the one wanted: what
        // the division drops of it does not change the whole part.
        let four = Wide::from(digits).shifted_up(2).div_ten(up.unsigned_abs());
        let twice = four.to_u128().map(u128::isqrt);
        return number(twice.map(|t| t.div_ceil(2)), false, scale);
    };
    let small = 10u128
        .checked_pow(up)
        .and_then(|ten| digits.checked_mul(ten));
    let square = match small {
        Some(square) => Some(Wide::from(square)),
        None => Wide::from(digits).checked_mul_ten(up),
    };
    number(square.and_then(Wide::sqrt), false, scale)
}

pub(crate) fn exp(n: Numeric) -> Result<Numeric> {
    if n.is_special() {
        return Ok(if n == Numeric::NEG_INFINITY { ZERO } else { n });
    }
    let value = to_f64(n);
    let weight = (value * LOG10_E).clamp(-MAX_RESULT_SCALE, MAX_RESULT_SCALE) as i32;
    let scale = scale(weight, &[n]);
    power_of_e(value, scale, || {
        Some(Fixed::new(n.mantissa, n.scale.into()))
    })
}

/// `exp_var`, of an exponent that is about `value`.
fn power_of_e(value: f64, scale: i32, exponent: impl Fn() -> Option<Fixed>) -> Result<Numeric> {
    if value.abs() >= MAX_RESULT_SCALE * 3.0 {
        return number((value < 0.0).then_some(0), false, scale);
    }
    let digits = exponent().and_then(|e| e.exp_digits(scale as u32));
    number(digits, false, scale)
}

pub(crate) fn ln(n: Numeric) -> Result<Numeric> {
    if n == Numeric::INFINITY || n.is_nan() {
        return Ok(n);
    }
    let digits = positive(n)?;
    let scale = scale(ln_weight(n), &[n]);
    let ln = Fixed::ln(digits, n.scale.into());
    number(ln.digits(scale as u32), ln.negative, scale)
}

pub(crate) fn log(base: Numeric, n: Numeric) -> Result<Numeric> {
    if base.is_nan() || n.is_nan() {
        return Ok(Numeric::NAN);
    }
    if base.is_special() || n.is_special() {
        // A negative one is refused before a zero.
        if base.mantissa < 0 || n.mantissa < 0 {
            return Err(bad_log("cannot take logarithm of a negative number"));
        }
        positive(base)?;
        positive(n)?;
        return Ok(match (base.is_special(), n.is_special()) {
            (true, true) => Numeric::NAN,
            (true, false) => ZERO,
            _ => Numeric::INFINITY,
        });
    }
    let (b, v) = (positive(base)?, positive(n)?);
    let scale = scale(ln_weight(n) - ln_weight(base), &[base, n]);
    let b = Fixed::ln(b, base.scale.into());
    if b.is_zero() {
        return Err(super::ops::division_by_zero());
    }
    let v = Fixed::ln(v, n.scale.into());
    number(v.ratio(b, scale as u32), v.negative != b.negative, scale)
}

/// Whether it has no fraction.
fn is_whole(n: Numeric) -> bool {
    n.is_special() || super::numeric::normalize(n).scale == 0
}

fn is_odd(n: Numeric) -> bool {
    !n.is_special() && super::numeric::normalize(n).mantissa % 2 != 0
}

/// `numeric_power`.
pub(crate) fn power(base: Numeric, by: Numeric) -> Result<Numeric> {
    let is_one = |n: Numeric| !n.is_special() && cmp(n, ONE).is_eq();
    if base.is_nan() || by.is_nan() {
        let one = by == ZERO || by.mantissa == 0 && !by.is_special() || is_one(base);
        return Ok(if one { ONE } else { Numeric::NAN });
    }
    if base.mantissa == 0 && by.mantissa < 0 {
        return Err(bad_power("zero raised to a negative power is undefined"));
    }
    let special = base.is_special() || by.is_special();
    if base.mantissa < 0 && !is_whole(by) {
        return Err(bad_power(
            "a negative number raised to a non-integer power yields a complex result",
        ));
    }
    if special {
        return Ok(infinite_power(base, by, is_one));
    }
    let whole = super::numeric::normalize(by);
    if whole.scale == 0
        && let Ok(n) = i32::try_from(whole.mantissa)
    {
        return whole_power(base, n, by.scale);
    }
    if base.mantissa == 0 {
        return number(Some(0), false, MIN_SIG_DIGITS);
    }
    let digits = base.mantissa.unsigned_abs();
    let ln = Fixed::ln(digits, base.scale.into());
    // A first product to eight digits says where the result's digits begin.
    let short = (8 - ln_weight(abs(base))).max(0);
    let first = ln.digits(short as u32).and_then(|d| {
        let w = Wide::product(
            &Wide::from(d).low(),
            &Wide::from(by.mantissa.unsigned_abs()).low(),
        );
        let half = Wide::from(5).checked_mul_ten(u32::from(by.scale).checked_sub(1)?);
        let w = half.map_or(Some(w), |h| w.checked_add(&h))?;
        i128::try_from(w.div_ten(by.scale.into()).to_u127()?).ok()
    });
    let negative = ln.negative != (by.mantissa < 0);
    let value = match first {
        Some(mantissa) => to_f64(Numeric {
            mantissa,
            scale: short as u16,
        }),
        None => {
            to_f64(by).abs()
                * ln.digits(short as u32).map_or(f64::MAX, |d| d as f64)
                * 10f64.powi(-short)
        }
    };
    let value = if negative { -value } else { value };
    if value.abs() > MAX_RESULT_SCALE * 3.01 {
        return number((value < 0.0).then_some(0), false, MAX_DISPLAY_SCALE);
    }
    let scale = scale((value * LOG10_E) as i32, &[base, by]);
    let result = power_of_e(value, scale, || ln.times(by.mantissa, by.scale.into()))?;
    number(
        Some(result.mantissa.unsigned_abs()),
        base.mantissa < 0 && is_odd(by),
        scale,
    )
}

fn abs(n: Numeric) -> Numeric {
    Numeric {
        mantissa: n.mantissa.abs(),
        ..n
    }
}

/// A power where one of the two is infinite, by POSIX's rules for `pow`.
fn infinite_power(base: Numeric, by: Numeric, is_one: impl Fn(Numeric) -> bool) -> Numeric {
    if is_one(base) || by.mantissa == 0 {
        return ONE;
    }
    if base.mantissa == 0 {
        return ZERO;
    }
    if by.is_special() {
        if is_one(abs(base)) && !base.is_special() {
            return ONE;
        }
        let grows = base.is_special() || cmp(abs(base), ONE).is_gt();
        return if grows == (by.mantissa > 0) {
            Numeric::INFINITY
        } else {
            ZERO
        };
    }
    match (by.mantissa > 0, base.mantissa > 0) {
        (false, _) => ZERO,
        (true, false) if is_odd(by) => Numeric::NEG_INFINITY,
        _ => Numeric::INFINITY,
    }
}

/// `power_var_int`: the base to the `n`th, as exact as the result shows.
fn whole_power(base: Numeric, n: i32, by_scale: u16) -> Result<Numeric> {
    let g = Groups::of(base);
    let mut weight = 0.0;
    if g.count > 0 {
        let used = g.count.min(4);
        let first = g.first[..used].iter();
        let digits = first.fold(0.0, |f, d| f * 10_000.0 + f64::from(*d));
        let power = f64::from((g.weight - (used as i32 - 1)) * 4);
        weight = f64::from(n) * (digits.log10() + power);
    }
    // Past Postgres's own largest.
    if weight > 131_072.0 {
        return Err(overflow());
    }
    if weight + 1.0 < f64::from(-MAX_DISPLAY_SCALE) {
        return number(Some(0), false, MAX_DISPLAY_SCALE);
    }
    let by = Numeric {
        mantissa: 0,
        scale: by_scale,
    };
    let scale = scale(weight as i32, &[base, by]);
    let digits = exact_power(base, n, scale).or_else(|| {
        let ln = Fixed::ln(base.mantissa.unsigned_abs(), base.scale.into());
        ln.times(n.into(), 0)?.exp_digits(scale as u32)
    });
    number(digits, base.mantissa < 0 && n % 2 != 0, scale)
}

/// The magnitude of `base^n` times `10^scale` to the nearest integer, where
/// the power's own digits fit: where the exact value lies between two
/// results, it has few enough to.
fn exact_power(base: Numeric, n: i32, scale: i32) -> Option<u128> {
    if base.mantissa == 0 {
        return match n {
            0 => 10u128.checked_pow(scale as u32),
            _ => Some(0),
        };
    }
    if let Some(digits) = small_power(base, n, scale) {
        return Some(digits);
    }
    let (mut m, mut own) = (base.mantissa.unsigned_abs(), i64::from(base.scale));
    while m % 10 == 0 {
        (m, own) = (m / 10, own - 1);
    }
    let mut power = Wide::from(1);
    let (mut square, mut left) = (Wide::from(m), n.unsigned_abs());
    while m > 1 && left > 0 {
        if left & 1 == 1 {
            power = checked_product(&power, &square)?;
        }
        left >>= 1;
        if left > 0 {
            square = checked_product(&square, &square)?;
        }
    }
    let ten = i64::from(scale) - own * i64::from(n);
    let half_up = |w: Wide, half: Wide| w.checked_add(&half);
    if n >= 0 {
        if ten >= 0 {
            return power.checked_mul_ten(ten.try_into().ok()?)?.to_u127();
        }
        let down = u32::try_from(-ten).ok()?;
        let Some(half) = Wide::from(5).checked_mul_ten(down - 1) else {
            // More than twice what 256 bits hold.
            return Some(0);
        };
        return half_up(power, half)?.div_ten(down).to_u127();
    }
    if ten < 0 {
        return Some(0);
    }
    let ones = Wide::from(1).checked_mul_ten(ten.try_into().ok()?)?;
    let half = power.shifted_down(1);
    half_up(ones, half)?.div_wide(&power).to_u127()
}

/// [`exact_power`] where all of it fits an `i128`; `None` where not.
fn small_power(base: Numeric, n: i32, scale: i32) -> Option<u128> {
    let n = u32::try_from(n).ok()?;
    let power = base.mantissa.checked_pow(n)?.unsigned_abs();
    let own = u32::from(base.scale).checked_mul(n)?;
    let digits = match (scale as u32).checked_sub(own) {
        Some(ten) => power.checked_mul(10u128.checked_pow(ten)?)?,
        None => {
            let ten = 10u128.checked_pow(own - scale as u32)?;
            power.checked_add(ten / 2)? / ten
        }
    };
    (digits >> 127 == 0).then_some(digits)
}

/// The product of two numbers, if each and it take at most 256 bits.
fn checked_product(a: &Wide, b: &Wide) -> Option<Wide> {
    (a.bits() + b.bits() <= 256).then(|| Wide::product(&a.low(), &b.low()))
}
