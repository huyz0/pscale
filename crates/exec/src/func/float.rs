//! `float.c`: arithmetic, logarithms and trigonometry on `real` and
//! `double precision`. The elementary functions are the platform's libm,
//! as in Postgres; the inverse hyperbolic ones, which Rust computes its
//! own way, are glibc's algorithms.

use std::f64::consts::PI;
use std::hint::black_box;
use std::sync::LazyLock;

use super::kernel::{Float4, Float8, Int4};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::ops::{float_overflow, float_underflow};

table! {
    1394 "abs" (x: Float4) -> Float4 = Ok(x.abs());
    1395 "abs" (x: Float8) -> Float8 = Ok(x.abs());
    1601 "acos" (x: Float8) -> Float8 = unit(x).map(f64::acos);
    2732 "acosd" (x: Float8) -> Float8 = unit(x).map(acosd);
    2466 "acosh" (x: Float8) -> Float8 = acosh(x);
    1600 "asin" (x: Float8) -> Float8 = unit(x).map(f64::asin);
    2731 "asind" (x: Float8) -> Float8 = unit(x).map(asind);
    2465 "asinh" (x: Float8) -> Float8 = Ok(asinh(x));
    1602 "atan" (x: Float8) -> Float8 = Ok(x.atan());
    1603 "atan2" (y: Float8, x: Float8) -> Float8 = Ok(y.atan2(x));
    2734 "atan2d" (y: Float8, x: Float8) -> Float8 = Ok(y.atan2(x) / DEGREES.atan_1_0 * 45.0);
    2733 "atand" (x: Float8) -> Float8 = Ok(x.atan() / DEGREES.atan_1_0 * 45.0);
    2467 "atanh" (x: Float8) -> Float8 = atanh(x);
    1345 "cbrt" (x: Float8) -> Float8 = in_range(x.cbrt(), x.is_infinite(), x == 0.0);
    2308 "ceil" (x: Float8) -> Float8 = Ok(x.ceil());
    2320 "ceiling" (x: Float8) -> Float8 = Ok(x.ceil());
    1605 "cos" (x: Float8) -> Float8 = finite(x).map(f64::cos);
    2736 "cosd" (x: Float8) -> Float8 = finite(x).map(cosd);
    2463 "cosh" (x: Float8) -> Float8 = Ok(x.cosh());
    1607 "cot" (x: Float8) -> Float8 = finite(x).map(|x| 1.0 / x.tan());
    2738 "cotd" (x: Float8) -> Float8 = finite(x).map(cotd);
    1608 "degrees" (x: Float8) -> Float8 = in_range(x / RADIANS_PER_DEGREE, x.is_infinite(), x == 0.0);
    1347 "exp" (x: Float8) -> Float8 = in_range(x.exp(), x.is_infinite(), x == f64::NEG_INFINITY);
    2309 "floor" (x: Float8) -> Float8 = Ok(x.floor());
    1341 "ln" (x: Float8) -> Float8 = logarithm(x, f64::ln);
    1340 "log" (x: Float8) -> Float8 = logarithm(x, f64::log10);
    1194 "log10" (x: Float8) -> Float8 = logarithm(x, f64::log10);
    1610 "pi" () -> Float8 = Ok(PI);
    1346 "pow" (x: Float8, y: Float8) -> Float8 = power(x, y);
    1368 "power" (x: Float8, y: Float8) -> Float8 = power(x, y);
    1609 "radians" (x: Float8) -> Float8 = in_range(x * RADIANS_PER_DEGREE, x.is_infinite(), x == 0.0);
    1342 "round" (x: Float8) -> Float8 = Ok(x.round_ties_even());
    2310 "sign" (x: Float8) -> Float8 = Ok(f64::from(i8::from(x > 0.0) - i8::from(x < 0.0)));
    1604 "sin" (x: Float8) -> Float8 = finite(x).map(f64::sin);
    2735 "sind" (x: Float8) -> Float8 = finite(x).map(sind);
    2462 "sinh" (x: Float8) -> Float8 = Ok(x.sinh());
    1344 "sqrt" (x: Float8) -> Float8 = sqrt(x);
    1606 "tan" (x: Float8) -> Float8 = finite(x).map(f64::tan);
    2737 "tand" (x: Float8) -> Float8 = finite(x).map(tand);
    2464 "tanh" (x: Float8) -> Float8 = Ok(x.tanh());
    1343 "trunc" (x: Float8) -> Float8 = Ok(x.trunc());
    320 "width_bucket" (x: Float8, lo: Float8, hi: Float8, n: Int4) -> Int4 = width_bucket(x, lo, hi, n);
}

const RADIANS_PER_DEGREE: f64 = 0.017_453_292_519_943_295;

fn error(state: SqlState, message: &str) -> ExecError {
    ExecError::new(state, message)
}

/// `v`, unless it overflowed to an infinity that no argument was, or
/// underflowed to a zero that is not exact.
fn in_range(v: f64, infinite: bool, zero: bool) -> Result<f64> {
    if v.is_infinite() && !infinite {
        return Err(float_overflow());
    }
    if v == 0.0 && !zero {
        return Err(float_underflow());
    }
    Ok(v)
}

fn out_of_range() -> ExecError {
    error(SqlState::NumericValueOutOfRange, "input is out of range")
}

/// An angle: anything but an infinity.
fn finite(x: f64) -> Result<f64> {
    if x.is_infinite() {
        return Err(out_of_range());
    }
    Ok(x)
}

/// A sine: from -1 to 1, or NaN.
fn unit(x: f64) -> Result<f64> {
    if !(-1.0..=1.0).contains(&x) && !x.is_nan() {
        return Err(out_of_range());
    }
    Ok(x)
}

fn sqrt(x: f64) -> Result<f64> {
    if x < 0.0 {
        return Err(error(
            SqlState::InvalidArgumentForPowerFunction,
            "cannot take square root of a negative number",
        ));
    }
    Ok(x.sqrt())
}

fn logarithm(x: f64, f: impl Fn(f64) -> f64) -> Result<f64> {
    if x <= 0.0 {
        return Err(error(
            SqlState::InvalidArgumentForLog,
            if x == 0.0 {
                "cannot take logarithm of zero"
            } else {
                "cannot take logarithm of a negative number"
            },
        ));
    }
    Ok(f(x))
}

/// `dpow`: IEEE 754's `pow`, which Postgres's special cases spell out,
/// with the undefined ones refused.
fn power(x: f64, y: f64) -> Result<f64> {
    if x.is_nan() || y.is_nan() {
        return Ok(if x == 1.0 || y == 0.0 { 1.0 } else { f64::NAN });
    }
    if x == 0.0 && y < 0.0 {
        return Err(error(
            SqlState::InvalidArgumentForPowerFunction,
            "zero raised to a negative power is undefined",
        ));
    }
    if x < 0.0 && y.floor() != y {
        return Err(error(
            SqlState::InvalidArgumentForPowerFunction,
            "a negative number raised to a non-integer power yields a complex result",
        ));
    }
    let special = x.is_infinite() || y.is_infinite();
    in_range(x.powf(y), special, special || x == 0.0)
}

fn width_bucket(x: f64, lo: f64, hi: f64, n: i32) -> Result<i32> {
    let bad = |m| error(SqlState::InvalidArgumentForWidthBucket, m);
    if n <= 0 {
        return Err(bad("count must be greater than zero"));
    }
    if x.is_nan() || lo.is_nan() || hi.is_nan() {
        return Err(bad("operand, lower bound, and upper bound cannot be NaN"));
    }
    if lo.is_infinite() || hi.is_infinite() {
        return Err(bad("lower and upper bounds must be finite"));
    }
    if lo == hi {
        return Err(bad("lower bound cannot equal upper bound"));
    }
    let past = || {
        n.checked_add(1)
            .ok_or_else(|| error(SqlState::NumericValueOutOfRange, "integer out of range"))
    };
    // Mirrored where the bounds descend, so that one side is written once.
    let (x, lo, hi) = if lo < hi { (x, lo, hi) } else { (-x, -lo, -hi) };
    if x < lo {
        return Ok(0);
    }
    if x >= hi {
        return past();
    }
    // Halved where the difference of the bounds overflows.
    let part = if (hi - lo).is_infinite() {
        (x / 2.0 - lo / 2.0) / (hi / 2.0 - lo / 2.0)
    } else {
        (x - lo) / (hi - lo)
    };
    // The quotient may round up to the upper bound.
    Ok(((f64::from(n) * part) as i32).min(n - 1) + 1)
}

/// The values the functions in degrees divide by, so that they are exact
/// at multiples of 30 or 45 degrees. Computed when the program runs, by the
/// functions they correct.
struct Degrees {
    sin_30: f64,
    one_minus_cos_60: f64,
    asin_0_5: f64,
    acos_0_5: f64,
    atan_1_0: f64,
}

static DEGREES: LazyLock<Degrees> = LazyLock::new(|| Degrees {
    sin_30: (black_box(30.0) * RADIANS_PER_DEGREE).sin(),
    one_minus_cos_60: 1.0 - (black_box(60.0) * RADIANS_PER_DEGREE).cos(),
    asin_0_5: black_box(0.5f64).asin(),
    acos_0_5: black_box(0.5f64).acos(),
    atan_1_0: black_box(1.0f64).atan(),
});

/// Sine and cosine at 45 degrees, whose quotients `tand` and `cotd` divide
/// by.
static AT_45: LazyLock<(f64, f64)> = LazyLock::new(|| (sind_q1(45.0), cosd_q1(45.0)));

fn asind_q1(x: f64) -> f64 {
    if x <= 0.5 {
        x.asin() / DEGREES.asin_0_5 * 30.0
    } else {
        90.0 - x.acos() / DEGREES.acos_0_5 * 60.0
    }
}

fn acosd_q1(x: f64) -> f64 {
    if x <= 0.5 {
        90.0 - x.asin() / DEGREES.asin_0_5 * 30.0
    } else {
        x.acos() / DEGREES.acos_0_5 * 60.0
    }
}

fn acosd(x: f64) -> f64 {
    if x >= 0.0 {
        acosd_q1(x)
    } else {
        90.0 + asind_q1(-x)
    }
}

fn asind(x: f64) -> f64 {
    if x >= 0.0 { asind_q1(x) } else { -asind_q1(-x) }
}

fn sind_0_to_30(x: f64) -> f64 {
    (x * RADIANS_PER_DEGREE).sin() / DEGREES.sin_30 / 2.0
}

fn cosd_0_to_60(x: f64) -> f64 {
    1.0 - (1.0 - (x * RADIANS_PER_DEGREE).cos()) / DEGREES.one_minus_cos_60 / 2.0
}

fn sind_q1(x: f64) -> f64 {
    if x <= 30.0 {
        sind_0_to_30(x)
    } else {
        cosd_0_to_60(90.0 - x)
    }
}

fn cosd_q1(x: f64) -> f64 {
    if x <= 60.0 {
        cosd_0_to_60(x)
    } else {
        sind_0_to_30(90.0 - x)
    }
}

/// An angle in the first quadrant that stands for `x`, and the signs of
/// `x`'s sine and cosine.
fn quadrant(x: f64) -> (f64, f64, f64) {
    let (mut x, mut sin, mut cos) = (x % 360.0, 1.0, 1.0);
    if x < 0.0 {
        x = -x;
        sin = -sin;
    }
    if x > 180.0 {
        x = 360.0 - x;
        sin = -sin;
    }
    if x > 90.0 {
        x = 180.0 - x;
        cos = -cos;
    }
    (x, sin, cos)
}

fn cosd(x: f64) -> f64 {
    let (x, _, sign) = quadrant(x);
    sign * cosd_q1(x)
}

fn sind(x: f64) -> f64 {
    let (x, sign, _) = quadrant(x);
    sign * sind_q1(x)
}

fn tand(x: f64) -> f64 {
    let (x, sin, cos) = quadrant(x);
    let (sin_45, cos_45) = *AT_45;
    // Adding zero makes a negative zero positive.
    sin * cos * (sind_q1(x) / cosd_q1(x) / (sin_45 / cos_45)) + 0.0
}

fn cotd(x: f64) -> f64 {
    let (x, sin, cos) = quadrant(x);
    let (sin_45, cos_45) = *AT_45;
    sin * cos * (cosd_q1(x) / sind_q1(x) / (cos_45 / sin_45)) + 0.0
}

/// 2^28, past which adding one to a square changes nothing.
const LARGE: f64 = 268_435_456.0;
/// 2^-28.
const SMALL: f64 = 1.0 / LARGE;

fn asinh(x: f64) -> f64 {
    let a = x.abs();
    if a < SMALL || !a.is_finite() {
        return x;
    }
    let w = if a > LARGE {
        a.ln() + std::f64::consts::LN_2
    } else if a > 2.0 {
        (2.0 * a + 1.0 / ((a * a + 1.0).sqrt() + a)).ln()
    } else {
        let t = a * a;
        (a + t / (1.0 + (1.0 + t).sqrt())).ln_1p()
    };
    w.copysign(x)
}

fn acosh(x: f64) -> Result<f64> {
    if x < 1.0 {
        return Err(out_of_range());
    }
    Ok(if x > LARGE {
        x.ln() + std::f64::consts::LN_2
    } else if x > 2.0 {
        (2.0 * x - 1.0 / (x + (x * x - 1.0).sqrt())).ln()
    } else {
        let t = x - 1.0;
        (t + (2.0 * t + t * t).sqrt()).ln_1p()
    })
}

fn atanh(x: f64) -> Result<f64> {
    let a = unit(x)?.abs();
    if a < SMALL {
        return Ok(x);
    }
    if a == 1.0 {
        return Ok(f64::INFINITY.copysign(x));
    }
    let w = if a < 0.5 {
        let t = a + a;
        0.5 * (t + t * a / (1.0 - a)).ln_1p()
    } else {
        0.5 * ((a + a) / (1.0 - a)).ln_1p()
    };
    Ok(w.copysign(x))
}
