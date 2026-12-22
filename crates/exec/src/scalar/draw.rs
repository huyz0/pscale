//! Random numbers in a range (`pseudorandomfuncs.c`, `random_var` of
//! `numeric.c`): the same ones Postgres draws after the same seed.

use super::numeric::{add, sub, widen};
use super::prng::Prng;
use crate::error::{ExecError, Result, SqlState};
use crate::types::Numeric;

fn refused(what: impl Into<String>) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, what)
}

fn no_range() -> ExecError {
    refused("lower bound must be less than or equal to upper bound")
}

/// A number from `least` up to and including `most`.
#[inline]
pub(crate) fn between(p: &mut Prng, least: i64, most: i64) -> Result<i64> {
    if least > most {
        return Err(no_range());
    }
    Ok(p.between(least, most))
}

/// Digits of `numeric`'s own base, which decide how many numbers are drawn.
const BASE: u64 = 10_000;

/// The same for `numeric`, with as many decimals as the bounds have.
pub(crate) fn numeric(p: &mut Prng, least: Numeric, most: Numeric) -> Result<Numeric> {
    for (bound, side) in [(least, "lower"), (most, "upper")] {
        if bound.is_nan() {
            return Err(refused(format!("{side} bound cannot be NaN")));
        }
        if bound.is_special() {
            return Err(refused(format!("{side} bound cannot be infinity")));
        }
    }
    let scale = least.scale.max(most.scale);
    let range = sub(most, least)?;
    if range.mantissa < 0 {
        return Err(no_range());
    }
    let mut range = widen(range, scale)? as u128;
    if range == 0 {
        return Ok(Numeric {
            mantissa: widen(least, scale)?,
            scale,
        });
    }
    // The digits after the point fill whole ones of the base: the last one
    // ends in zeroes, and is a multiple of `unit`.
    let unit = 10u64.pow((4 - u32::from(scale) % 4) % 4);
    if range < u128::from(BASE.pow(4) / unit) {
        // At most four digits are one draw, which counts in the last decimals.
        let offset = Numeric {
            mantissa: p.up_to(range as u64).into(),
            scale,
        };
        return add(least, offset);
    }
    let mut digits = [0u64; 11];
    let mut at = digits.len();
    let last = u128::from(BASE / unit);
    at -= 1;
    digits[at] = (range % last) as u64 * unit;
    range /= last;
    while range > 0 {
        at -= 1;
        digits[at] = (range % u128::from(BASE)) as u64;
        range /= u128::from(BASE);
    }
    let most = &digits[at..];
    let n = most.len();
    let head = 4;
    let lead = most[..head].iter().fold(0, |v, d| v * BASE + d);
    let mut drawn = [0u64; 11];
    let drawn = &mut drawn[..n];
    loop {
        split(p.up_to(lead), &mut drawn[..head]);
        let whole = if unit == 1 { n } else { n - 1 };
        let mut i = head;
        while i + 3 < whole {
            // The last of the four digits comes from the highest part.
            split(p.up_to(BASE.pow(4) - 1), &mut drawn[i..i + 4]);
            drawn[i..i + 4].reverse();
            i += 4;
        }
        while i < whole {
            drawn[i] = p.up_to(BASE - 1);
            i += 1;
        }
        if i < n {
            drawn[i] = p.up_to(BASE / unit - 1) * unit;
        }
        if &*drawn <= most {
            break;
        }
    }
    let (end, rest) = drawn.split_last().unwrap_or((&0, &[]));
    let above = rest
        .iter()
        .fold(0, |v, d| v * i128::from(BASE) + i128::from(*d));
    let offset = Numeric {
        mantissa: above * last as i128 + i128::from(end / unit),
        scale,
    };
    add(least, offset)
}

/// `v` as digits of the base, the highest first.
fn split(mut v: u64, digits: &mut [u64]) {
    for d in digits.iter_mut().rev() {
        *d = v % BASE;
        v /= BASE;
    }
}
