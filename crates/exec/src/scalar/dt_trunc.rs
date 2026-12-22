//! `date_trunc`, `date_bin`, `age` and `OVERLAPS` (Postgres's
//! `timestamp.c` and `date.c`).

use super::datetime::{
    TS_INFINITY, TS_NEG_INFINITY, USECS_PER_DAY, civil_from_days, days_of, is_finite, valid,
};
use super::dt_fields::days_in;
use super::dt_part::monday;
use super::dt_units::{Named, Unit};
use super::interval;
use super::timestamptz::{self, local_of, utc_of};
use super::tz::Zone;
use crate::error::{ExecError, Result, SqlState};
use crate::types::Interval;

const SECOND: i64 = 1_000_000;

/// The start of the year, or of the group of years, that `year` is in; 0
/// is 1 BC.
fn year_of(unit: Unit, year: i64) -> i64 {
    // Centuries begin in 1, 101 and so on, and in 100 BC, 200 BC before.
    let group = |n: i64| {
        if year > 0 {
            (year + n - 1) / n * n - (n - 1)
        } else {
            -((n - 1 - (year - 1)) / n) * n + 1
        }
    };
    match unit {
        Unit::Decade => year.div_euclid(10) * 10,
        Unit::Century => group(100),
        Unit::Millennium => group(1_000),
        _ => year,
    }
}

/// `local`, of clocks, at the start of its unit; `None` out of range. The
/// unit is one of those that `truncates` says.
#[inline]
fn start(unit: Unit, local: i64) -> Option<i64> {
    let whole = |size: i64| Some(local - local.rem_euclid(size));
    let days = local.div_euclid(USECS_PER_DAY);
    let days = match unit {
        Unit::Microsecond => return Some(local),
        Unit::Millisecond => return whole(1_000),
        Unit::Second => return whole(SECOND),
        Unit::Minute => return whole(60 * SECOND),
        Unit::Hour => return whole(3_600 * SECOND),
        Unit::Day => days,
        Unit::Week => monday(days),
        Unit::Month => days + 1 - i64::from(civil_from_days(days).2),
        _ => {
            let (year, month, _) = civil_from_days(days);
            let month = match unit {
                Unit::Quarter => (month - 1) / 3 * 3 + 1,
                _ => 1,
            };
            let year = i32::try_from(year_of(unit, year)).ok()?;
            days_of(year, month as i32, 1)?.into()
        }
    };
    days.checked_mul(USECS_PER_DAY)
}

fn truncates(unit: Unit) -> bool {
    !matches!(unit, Unit::Zone | Unit::ZoneHour | Unit::ZoneMinute)
}

/// `timestamp_trunc`, and with a zone `timestamptz_trunc_internal`.
#[inline]
pub(crate) fn timestamp(name: Named<'_>, t: i64, zone: Option<&Zone>) -> Result<i64> {
    if !is_finite(t) {
        return Ok(t);
    }
    let ty = match zone {
        Some(_) => "timestamp with time zone",
        None => "timestamp without time zone",
    };
    let unit = name.unit(ty)?;
    if !truncates(unit) {
        return Err(name.unsupported(ty));
    }
    let to = match zone {
        None => start(unit, t),
        Some(zone) => {
            let local = local_of(t, zone);
            let to = start(unit, local);
            match unit {
                // The same offset holds: only a longer unit can cross a
                // change of it.
                Unit::Microsecond
                | Unit::Millisecond
                | Unit::Second
                | Unit::Minute
                | Unit::Hour => to.map(|to| to + (t - local)),
                _ => to.map(|to| utc_of(to, zone)),
            }
        }
    };
    to.filter(|&t| valid(t))
        .ok_or_else(timestamptz::out_of_range)
}

/// `interval_trunc`.
pub(crate) fn interval(name: Named<'_>, v: Interval) -> Result<Interval> {
    if !v.is_finite() {
        return Ok(v);
    }
    let unit = name.unit("interval")?;
    let months = |n: i32| Interval {
        months: v.months / n * n,
        ..Interval::default()
    };
    let micros = |n: i64| Interval {
        micros: v.micros / n * n,
        ..v
    };
    Ok(match unit {
        Unit::Microsecond => v,
        Unit::Millisecond => micros(1_000),
        Unit::Second => micros(SECOND),
        Unit::Minute => micros(60 * SECOND),
        Unit::Hour => micros(3_600 * SECOND),
        Unit::Day => Interval { micros: 0, ..v },
        Unit::Month => months(1),
        Unit::Quarter => months(3),
        Unit::Year => months(12),
        Unit::Decade => months(120),
        Unit::Century => months(1_200),
        Unit::Millennium => months(12_000),
        Unit::Week => {
            let e = name.unsupported("interval");
            return Err(e.with_detail("Months usually have fractional weeks."));
        }
        _ => return Err(name.unsupported("interval")),
    })
}

fn bad(message: &'static str) -> ExecError {
    ExecError::new(SqlState::DatetimeFieldOverflow, message)
}

/// `timestamp_bin`: the start of the stride from `origin` that `t` is in.
#[inline]
pub(crate) fn bin(stride: Interval, t: i64, origin: i64) -> Result<i64> {
    if !is_finite(t) {
        return Ok(t);
    }
    if !is_finite(origin) {
        return Err(bad("origin out of range"));
    }
    if !stride.is_finite() {
        return Err(bad("timestamps cannot be binned into infinite intervals"));
    }
    if stride.months != 0 {
        return Err(ExecError::new(
            SqlState::FeatureNotSupported,
            "timestamps cannot be binned into intervals containing months or years",
        ));
    }
    let days = i64::from(stride.days).checked_mul(USECS_PER_DAY);
    let size = days.and_then(|d| d.checked_add(stride.micros));
    let size = size.ok_or_else(interval::out_of_range)?;
    if size <= 0 {
        return Err(bad("stride must be greater than zero"));
    }
    let from = t.checked_sub(origin).ok_or_else(interval::out_of_range)?;
    let past = from.rem_euclid(size);
    if past == 0 {
        return Ok(t);
    }
    t.checked_sub(past)
        .filter(|&to| from >= 0 || valid(to))
        .ok_or_else(timestamptz::out_of_range)
}

/// The end that an infinity makes `a - b`; `None` of finite times.
#[inline]
fn endless(a: i64, b: i64) -> Option<Result<Interval>> {
    if is_finite(a) && is_finite(b) {
        return None;
    }
    Some(match (a, b) {
        _ if a == b => Err(interval::out_of_range()),
        (TS_INFINITY, _) | (_, TS_NEG_INFINITY) => Ok(Interval::INFINITY),
        _ => Ok(Interval::NEG_INFINITY),
    })
}

/// `timestamp_age`, and with a zone `timestamptz_age`: the years, months,
/// days and time from `b` to `a` as clocks count them.
#[inline]
pub(crate) fn age(a: i64, b: i64, zone: Option<&Zone>) -> Result<Interval> {
    if let Some(end) = endless(a, b) {
        return end;
    }
    let (late, early) = (a.max(b), a.min(b));
    let fields = |t: i64| {
        let local = zone.map_or(t, |z| local_of(t, z));
        let day = local.div_euclid(USECS_PER_DAY);
        (civil_from_days(day), local.rem_euclid(USECS_PER_DAY))
    };
    let ((year, month, day), time) = fields(late);
    let ((from_year, from_month, from_day), from_time) = fields(early);
    // Borrows without branches: random times take either way.
    let micros = time - from_time;
    let borrow = i64::from(micros < 0);
    let micros = micros + borrow * USECS_PER_DAY;
    let mut days = i64::from(day) - i64::from(from_day) - borrow;
    let mut months = (year - from_year) * 12 + i64::from(month) - i64::from(from_month);
    // Years of a date in range fit.
    let length = i64::from(days_in(from_year as i32, from_month as i32));
    // Two months are more than the 31 days there can be too few.
    for _ in 0..2 {
        let borrow = i64::from(days < 0);
        days += borrow * length;
        months -= borrow;
    }
    let sign = 1 - 2 * i64::from(a < b);
    Ok(Interval {
        months: (sign * months) as i32,
        days: (sign * days) as i32,
        micros: sign * micros,
    })
}

/// `overlaps_timestamp` and its kin: whether two spans, each of a time and
/// a time or a null, have a moment in common. A null end leaves open how
/// far a span goes from the other.
pub(crate) fn overlaps<T: Ord>(
    a: (Option<T>, Option<T>),
    b: (Option<T>, Option<T>),
) -> Option<bool> {
    // The earlier end first, or the one that is known.
    let order = |span| match span {
        (Some(x), Some(y)) if x > y => Some((y, Some(x))),
        (Some(x), y) => Some((x, y)),
        (None, Some(y)) => Some((y, None)),
        (None, None) => None,
    };
    let (mut a, mut b) = (order(a)?, order(b)?);
    if a.0 > b.0 {
        std::mem::swap(&mut a, &mut b);
    }
    if a.0 == b.0 {
        return (a.1.is_some() && b.1.is_some()).then_some(true);
    }
    if b.0 < a.1? {
        return Some(true);
    }
    b.1.map(|_| false)
}
