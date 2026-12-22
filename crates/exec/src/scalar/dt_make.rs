//! Dates and times made of numbers: `make_date` and its kin,
//! `to_timestamp`, and the time in a UUID.

use super::datetime::{
    self, EPOCH_US, TS_INFINITY, TS_NEG_INFINITY, USECS_PER_DAY, days_of, valid,
};
use super::dt_fields::{Tm, validate_date};
use super::dt_parse::{self, DtErr};
use super::dt_tables::DATE_M;
use super::interval;
use super::timestamptz::{self, from_zone, shifted, zone_named};
use crate::error::{ExecError, Result, SqlState};
use crate::types::Interval;

#[cold]
fn overflow(message: String) -> ExecError {
    ExecError::new(SqlState::DatetimeFieldOverflow, message)
}

/// `%02g` of C: six digits, as an exponent where the number is long.
struct G(f64);

impl std::fmt::Display for G {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.0;
        if !v.is_finite() {
            let text = match v {
                f64::INFINITY => "Infinity",
                f64::NEG_INFINITY => "-Infinity",
                _ => "NaN",
            };
            return f.write_str(text);
        }
        let text = format!("{v:.5e}");
        let (digits, exp) = text.split_once('e').unwrap_or((&text, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        let short = |s: &str| match s.contains('.') {
            true => s.trim_end_matches('0').trim_end_matches('.').to_owned(),
            false => s.to_owned(),
        };
        if (-4..6).contains(&exp) {
            let text = short(&format!("{v:.*}", (5 - exp) as usize));
            // As C pads: with a zero before a digit alone.
            return write!(f, "{text:0>width$}", width = f.width().unwrap_or(0));
        }
        let sign = if exp < 0 { '-' } else { '+' };
        write!(f, "{}e{sign}{:02}", short(digits), exp.abs())
    }
}

/// A year, before Christ if negative, a month and a day, as days since
/// 2000-01-01; an error through one of the two functions, that a field or
/// that the date is out of range.
fn day(tm: &mut Tm) -> std::result::Result<i64, &'static str> {
    let bc = tm.year < 0;
    if bc {
        tm.year = tm.year.wrapping_neg();
    }
    validate_date(DATE_M, false, false, bc, tm).map_err(|_| "date field value")?;
    days_of(tm.year, tm.mon, tm.mday)
        .map(i64::from)
        .ok_or("date")
}

/// `make_date`.
pub(crate) fn date(year: i32, month: i32, mday: i32) -> Result<i32> {
    let mut tm = Tm {
        year,
        mon: month,
        mday,
        ..Tm::default()
    };
    day(&mut tm)
        .and_then(|d| datetime::valid_date(d).ok_or("date"))
        .map_err(|what| {
            overflow(format!(
                "{what} out of range: {}-{:02}-{:02}",
                tm.year, tm.mon, tm.mday
            ))
        })
}

/// The microseconds of a time of day, unless `float_time_overflows`.
fn micros(hour: i32, min: i32, sec: f64) -> Option<i64> {
    let usecs = (sec * 1e6).round_ties_even();
    if !(0..=24).contains(&hour) || !(0..60).contains(&min) || !(0.0..=60e6).contains(&usecs) {
        return None;
    }
    let t = i64::from(hour * 60 + min) * 60_000_000 + usecs as i64;
    (t <= USECS_PER_DAY).then_some(t)
}

fn bad_time(hour: i32, min: i32, sec: f64) -> ExecError {
    overflow(format!(
        "time field value out of range: {hour}:{min:02}:{:02}",
        G(sec)
    ))
}

/// `make_time`.
pub(crate) fn time(hour: i32, min: i32, sec: f64) -> Result<i64> {
    micros(hour, min, sec).ok_or_else(|| bad_time(hour, min, sec))
}

/// `make_timestamp`.
pub(crate) fn timestamp(
    (year, month, mday): (i32, i32, i32),
    (hour, min, sec): (i32, i32, f64),
) -> Result<i64> {
    let mut tm = Tm {
        year,
        mon: month,
        mday,
        ..Tm::default()
    };
    let days = day(&mut tm)
        .map_err(|what| overflow(format!("{what} out of range: {year}-{month:02}-{mday:02}")))?;
    let time = time(hour, min, sec)?;
    days.checked_mul(USECS_PER_DAY)
        .and_then(|t| t.checked_add(time))
        .filter(|&t| valid(t))
        .ok_or_else(|| {
            overflow(format!(
                "timestamp out of range: {year}-{month:02}-{mday:02} {hour}:{min:02}:{:02}",
                G(sec)
            ))
        })
}

/// `make_timestamptz_at_timezone`: when clocks of `zone` showed `local`.
/// The zone is read by `parse_sane_timezone`.
pub(crate) fn in_zone(local: i64, zone: &[u8]) -> Result<i64> {
    let zone = &zone[..zone.len().min(255)];
    let bad = |text: String| ExecError::new(SqlState::InvalidParameterValue, text);
    let name = || String::from_utf8_lossy(zone);
    if zone.first().is_some_and(u8::is_ascii_digit) {
        let text = format!(
            "invalid input syntax for type numeric time zone: \"{}\"",
            name()
        );
        return Err(
            bad(text).with_hint("Numeric time zones must have \"-\" or \"+\" as first character.")
        );
    }
    match dt_parse::timezone(zone) {
        Ok(west) => shifted(local, -west),
        Err(DtErr::BadFormat) => from_zone(&zone_named(zone)?, local),
        Err(DtErr::TzDispOverflow) => Err(bad(format!(
            "numeric time zone \"{}\" out of range",
            name()
        ))),
        Err(_) => Err(bad(format!("time zone \"{}\" not recognized", name()))),
    }
}

/// `make_interval`.
pub(crate) fn interval(
    [years, months, weeks, days, hours, mins]: [i32; 6],
    secs: f64,
) -> Result<Interval> {
    let fields = || {
        let months = years.checked_mul(12)?.checked_add(months)?;
        Some((months, weeks.checked_mul(7)?.checked_add(days)?))
    };
    let fields = if secs.is_finite() { fields() } else { None };
    let (months, days) = fields.ok_or_else(interval::out_of_range)?;
    let usecs = (secs * 1e6).round_ties_even();
    if usecs.is_infinite() {
        return Err(ExecError::new(
            SqlState::NumericValueOutOfRange,
            "value out of range: overflow",
        ));
    }
    let fits = (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&usecs);
    let time = i64::from(hours) * 3_600_000_000 + i64::from(mins) * 60_000_000;
    fits.then_some(usecs as i64)
        .and_then(|t| t.checked_add(time))
        .map(|micros| Interval {
            months,
            days,
            micros,
        })
        .filter(|v| v.is_finite())
        .ok_or_else(interval::out_of_range)
}

/// `float8_timestamptz`: seconds since 1970.
#[inline]
pub(crate) fn from_unix(secs: f64) -> Result<i64> {
    if secs.is_nan() {
        return Err(overflow("timestamp cannot be NaN".into()));
    }
    if secs.is_infinite() {
        return Ok(if secs < 0.0 {
            TS_NEG_INFINITY
        } else {
            TS_INFINITY
        });
    }
    let to = ((secs + (EPOCH_US / 1_000_000) as f64) * 1e6).round_ties_even();
    // A number past an `i64` is held at its end, which is no valid time.
    let t = to as i64;
    if valid(t) {
        Ok(t)
    } else {
        Err(overflow(format!("timestamp out of range: \"{}\"", G(secs))))
    }
}

/// The version of a UUID of RFC 4122's variant.
#[inline]
pub(crate) fn uuid_version(v: u128) -> Option<i16> {
    ((v >> 62) & 3 == 2).then_some(((v >> 76) & 0xF) as i16)
}

/// `uuid_extract_timestamp`: of version 1 alone.
#[inline]
pub(crate) fn uuid_time(v: u128) -> Option<i64> {
    /// Days from 1582-10-15 to 2000-01-01.
    const BEFORE: i64 = 152_384;
    if uuid_version(v)? != 1 {
        return None;
    }
    let bits = |from: u32, n: u32| ((v >> from) & ((1 << n) - 1)) as i64;
    let ticks = bits(64, 12) << 48 | bits(80, 16) << 32 | bits(96, 32);
    Some(ticks / 10 - BEFORE * USECS_PER_DAY)
}

/// `lookup_timezone`: the zone a function is given by name.
pub(crate) fn zone_of(name: &[u8]) -> Result<super::tz::Zone> {
    use super::tz::Zone;
    use timestamptz::Named;
    Ok(match zone_named(name)? {
        Named::Zone(zone) | Named::Dynamic(zone, _) => zone,
        Named::Fixed(east) => Zone::fixed(-east).unwrap_or(Zone::GMT),
    })
}
