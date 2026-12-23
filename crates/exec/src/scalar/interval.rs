//! `interval` arithmetic (`timestamp.c`): months, days and microseconds
//! kept apart, the whole range's ends standing for the infinities.

use super::datetime::USECS_PER_DAY;
use crate::error::{ExecError, Result, SqlState};
use crate::types::Interval;

/// `DAYS_PER_MONTH`.
const DAYS_PER_MONTH: i32 = 30;
/// `SECS_PER_DAY`.
const SECS_PER_DAY: f64 = 86_400.0;

#[cold]
pub(crate) fn out_of_range() -> ExecError {
    ExecError::new(SqlState::DatetimeFieldOverflow, "interval out of range")
}

/// The result of an operation on finite intervals, which must be one.
#[inline]
fn finite(months: Option<i32>, days: Option<i32>, micros: Option<i64>) -> Result<Interval> {
    match (months, days, micros) {
        (Some(months), Some(days), Some(micros)) => Some(Interval {
            months,
            days,
            micros,
        }),
        _ => None,
    }
    .filter(|v| v.is_finite())
    .ok_or_else(out_of_range)
}

/// `interval_um`.
#[inline]
pub fn neg(v: Interval) -> Result<Interval> {
    match v {
        Interval::INFINITY => Ok(Interval::NEG_INFINITY),
        Interval::NEG_INFINITY => Ok(Interval::INFINITY),
        _ => finite(
            v.months.checked_neg(),
            v.days.checked_neg(),
            v.micros.checked_neg(),
        ),
    }
}

/// `interval_pl`.
#[inline]
pub fn add(a: Interval, b: Interval) -> Result<Interval> {
    if a.is_finite() && b.is_finite() {
        return finite(
            a.months.checked_add(b.months),
            a.days.checked_add(b.days),
            a.micros.checked_add(b.micros),
        );
    }
    match (a.is_finite(), b.is_finite()) {
        (false, false) if a != b => Err(out_of_range()),
        (false, _) => Ok(a),
        _ => Ok(b),
    }
}

/// `interval_mi`.
#[inline]
pub fn sub(a: Interval, b: Interval) -> Result<Interval> {
    if a.is_finite() && b.is_finite() {
        return finite(
            a.months.checked_sub(b.months),
            a.days.checked_sub(b.days),
            a.micros.checked_sub(b.micros),
        );
    }
    match (a.is_finite(), b.is_finite()) {
        (false, false) if a == b => Err(out_of_range()),
        (false, _) => Ok(a),
        _ => neg(b),
    }
}

/// `TSROUND`: to whole microseconds of seconds.
fn round6(x: f64) -> f64 {
    (x * 1e6).round_ties_even() / 1e6
}

/// `x`'s whole part, if an `int4` holds it.
fn whole(x: f64) -> Result<i32> {
    if (-2_147_483_648.0..2_147_483_648.0).contains(&x) {
        Ok(x as i32)
    } else {
        Err(out_of_range())
    }
}

/// Each part of `v` through `f`, a multiplication or division by one
/// number; fractions of months and days go down to days and seconds.
fn scaled(v: Interval, f: impl Fn(f64) -> f64) -> Result<Interval> {
    let (by_month, by_day) = (f(v.months.into()), f(v.days.into()));
    let months = whole(by_month)?;
    let days = whole(by_day)?;
    let month_days = round6((by_month - f64::from(months)) * f64::from(DAYS_PER_MONTH));
    let part = by_day - f64::from(days) + month_days - f64::from(month_days as i32);
    let mut secs = round6(part * SECS_PER_DAY);
    let mut days = Some(days);
    if secs.abs() >= SECS_PER_DAY {
        let more = (secs / SECS_PER_DAY) as i32;
        days = days.and_then(|d| d.checked_add(more));
        secs -= f64::from(more) * SECS_PER_DAY;
    }
    let days = days.and_then(|d| d.checked_add(month_days as i32));
    let micros = (f(v.micros as f64) + secs * 1e6).round_ties_even();
    let fits = (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&micros);
    finite(Some(months), days, fits.then_some(micros as i64))
}

/// `interval_mul`.
pub fn mul(v: Interval, by: f64) -> Result<Interval> {
    if by.is_nan() || (!v.is_finite() && by == 0.0) {
        return Err(out_of_range());
    }
    if !v.is_finite() {
        return if by < 0.0 { neg(v) } else { Ok(v) };
    }
    if by.is_infinite() {
        return match v.span().signum() {
            0 => Err(out_of_range()),
            sign if (sign < 0) == (by < 0.0) => Ok(Interval::INFINITY),
            _ => Ok(Interval::NEG_INFINITY),
        };
    }
    scaled(v, |x| x * by)
}

/// `interval_div`.
pub fn div(v: Interval, by: f64) -> Result<Interval> {
    if by == 0.0 {
        return Err(super::ops::division_by_zero());
    }
    if by.is_nan() || (!v.is_finite() && by.is_infinite()) {
        return Err(out_of_range());
    }
    if !v.is_finite() {
        return if by < 0.0 { neg(v) } else { Ok(v) };
    }
    scaled(v, |x| x / by)
}

/// Gives days and hours of opposite signs one sign.
fn align_hours(v: &mut Interval) {
    if v.days > 0 && v.micros < 0 {
        v.micros += USECS_PER_DAY;
        v.days -= 1;
    } else if v.days < 0 && v.micros > 0 {
        v.micros -= USECS_PER_DAY;
        v.days += 1;
    }
}

/// `interval_justify_hours`: 24 hours are a day.
#[inline]
pub fn justify_hours(mut v: Interval) -> Result<Interval> {
    if !v.is_finite() {
        return Ok(v);
    }
    let days = (v.micros / USECS_PER_DAY) as i32;
    v.micros %= USECS_PER_DAY;
    v.days = v.days.checked_add(days).ok_or_else(out_of_range)?;
    align_hours(&mut v);
    Ok(v)
}

/// Moves whole 30 days to months.
fn days_to_months(v: &mut Interval) -> Result<()> {
    let months = v.days / DAYS_PER_MONTH;
    v.days %= DAYS_PER_MONTH;
    v.months = v.months.checked_add(months).ok_or_else(out_of_range)?;
    Ok(())
}

/// `interval_justify_days`: 30 days are a month.
pub fn justify_days(mut v: Interval) -> Result<Interval> {
    if !v.is_finite() {
        return Ok(v);
    }
    days_to_months(&mut v)?;
    if v.months > 0 && v.days < 0 {
        v.days += DAYS_PER_MONTH;
        v.months -= 1;
    } else if v.months < 0 && v.days > 0 {
        v.days -= DAYS_PER_MONTH;
        v.months += 1;
    }
    Ok(v)
}

/// `interval_justify_interval`: both, and every part of one sign.
pub fn justify_interval(mut v: Interval) -> Result<Interval> {
    if !v.is_finite() {
        return Ok(v);
    }
    // Days first if that may prevent an overflow.
    if (v.days > 0 && v.micros > 0) || (v.days < 0 && v.micros < 0) {
        days_to_months(&mut v)?;
    }
    v.days += (v.micros / USECS_PER_DAY) as i32;
    v.micros %= USECS_PER_DAY;
    days_to_months(&mut v)?;
    if v.months > 0 && (v.days < 0 || (v.days == 0 && v.micros < 0)) {
        v.days += DAYS_PER_MONTH;
        v.months -= 1;
    } else if v.months < 0 && (v.days > 0 || (v.days == 0 && v.micros > 0)) {
        v.days -= DAYS_PER_MONTH;
        v.months += 1;
    }
    align_hours(&mut v);
    Ok(v)
}

/// The fields a type such as `interval day to second` names, a bit each.
pub(super) mod range {
    pub const MONTH: i32 = 1 << 1;
    pub const YEAR: i32 = 1 << 2;
    pub const DAY: i32 = 1 << 3;
    pub const HOUR: i32 = 1 << 10;
    pub const MINUTE: i32 = 1 << 11;
    pub const SECOND: i32 = 1 << 12;
    /// What the grammar can name, `year` to `minute to second`.
    pub const RUNS: [i32; 13] = [
        YEAR,
        MONTH,
        YEAR | MONTH,
        DAY,
        HOUR,
        MINUTE,
        SECOND,
        DAY | HOUR,
        DAY | HOUR | MINUTE,
        DAY | HOUR | MINUTE | SECOND,
        HOUR | MINUTE,
        HOUR | MINUTE | SECOND,
        MINUTE | SECOND,
    ];
    /// `INTERVAL_FULL_RANGE`: no fields named.
    pub const FULL: i32 = 0x7FFF;
}

/// `INTERVAL_RANGE`: the fields a typmod names.
pub(super) fn fields_of(typmod: i32) -> i32 {
    if typmod < 0 {
        range::FULL
    } else {
        (typmod >> 16) & 0x7FFF
    }
}

/// `AdjustIntervalForTypmod`: drops the fields finer than the last one
/// the typmod names, and rounds the seconds to its precision.
pub fn round(mut v: Interval, typmod: i32) -> Result<Interval> {
    if typmod < 0 || !v.is_finite() {
        return Ok(v);
    }
    let (fields, precision) = (fields_of(typmod), typmod & 0xFFFF);
    if fields != range::FULL && !range::RUNS.contains(&fields) {
        return Err(ExecError::new(
            SqlState::InternalError,
            format!("unrecognized interval typmod: {typmod}"),
        ));
    }
    // The finest field is the highest bit.
    let last = |bits: i32| fields != range::FULL && fields >> bits.trailing_zeros() == 1;
    if last(range::MONTH) || last(range::YEAR) {
        if fields == range::YEAR {
            v.months = v.months / 12 * 12;
        }
        (v.days, v.micros) = (0, 0);
    } else if last(range::DAY) {
        v.micros = 0;
    } else if last(range::HOUR) {
        v.micros = v.micros / 3_600_000_000 * 3_600_000_000;
    } else if last(range::MINUTE) {
        v.micros = v.micros / 60_000_000 * 60_000_000;
    }
    if precision == 0xFFFF {
        return Ok(v);
    }
    let Some(scale) = 6u32.checked_sub(precision as u32).map(|p| 10i64.pow(p)) else {
        return Err(ExecError::new(
            SqlState::InvalidParameterValue,
            format!("interval({precision}) precision must be between 0 and 6"),
        ));
    };
    let half = scale / 2;
    let moved = if v.micros < 0 {
        v.micros.checked_sub(half)
    } else {
        v.micros.checked_add(half)
    };
    let moved = moved.ok_or_else(out_of_range)?;
    v.micros = moved - moved % scale;
    Ok(v)
}
