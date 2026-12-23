//! `time` and `timetz`: microseconds since midnight, the second with its
//! seconds west of UTC (`date.c`).

use super::Style;
use super::datetime::{USECS_PER_DAY, field_error, parse_error};
use super::dt_decode::Decoded;
use super::dt_out::{push_offset, push_seconds, push2};
use super::dt_parse::{self, Fields};
use super::dt_time::decode_time_only;
use super::dt_zone::Clock;
use crate::error::{ExecError, Result, SqlState};
use crate::types::{Interval, TimeTz};

/// `ParseDateTime` then `DecodeTimeOnly`.
fn decode(s: &[u8], datatype: &str, style: &Style, now: Option<i64>) -> Result<(Fields, Decoded)> {
    let f = dt_parse::parse(s, dt_parse::MAX_DATE_LEN + 1);
    let f = f.map_err(|e| parse_error(e, None, datatype, s))?;
    let d = decode_time_only(&f, style.date.order, style.clock(now));
    let d = d.map_err(|e| parse_error(e, Some(&f), datatype, s))?;
    Ok((f, d))
}

/// `tm2time`.
fn micros(d: &Decoded) -> i64 {
    let secs = (i64::from(d.tm.hour) * 60 + i64::from(d.tm.min)) * 60 + i64::from(d.tm.sec);
    secs * 1_000_000 + i64::from(d.tm.fsec)
}

/// `time_in`.
pub fn time_in(s: &[u8], style: &Style, now: Option<i64>) -> Result<i64> {
    if let Some(t) = super::datetime::iso_time(s) {
        return Ok(t);
    }
    decode(s, "time", style, now).map(|(_, d)| micros(&d))
}

/// `timetz_in`.
pub fn timetz_in(s: &[u8], style: &Style, now: Option<i64>) -> Result<TimeTz> {
    let name = "time with time zone";
    let (f, d) = decode(s, name, style, now)?;
    let zone = d.place.west(&d.tm, &f, style.clock(now));
    let zone = zone.map_err(|e| parse_error(e, Some(&f), name, s))?;
    Ok(TimeTz {
        micros: micros(&d),
        zone,
    })
}

/// `AdjustTimeForTypmod`: `t` rounded to so many digits of a second.
#[inline]
pub fn round_time(t: i64, precision: i32) -> i64 {
    let Some(scale) = u32::try_from(precision)
        .ok()
        .and_then(|p| 6u32.checked_sub(p))
        .map(|p| 10i64.pow(p))
    else {
        return t;
    };
    (t + scale / 2) / scale * scale
}

/// `time_out`.
pub fn format_time(t: i64, out: &mut String) {
    let secs = (t / 1_000_000) as u32;
    push2(out, secs / 3600);
    out.push(':');
    push2(out, secs / 60 % 60);
    out.push(':');
    push_seconds(out, secs % 60, t % 1_000_000);
}

/// `timetz_out`.
pub fn format_timetz(t: TimeTz, out: &mut String) {
    format_time(t.micros, out);
    push_offset(out, t.zone.wrapping_neg(), false);
}

/// `t` moved into a day.
#[inline]
fn wrapped(t: i64) -> i64 {
    t.rem_euclid(USECS_PER_DAY)
}

#[cold]
fn infinite(what: &str) -> ExecError {
    ExecError::new(
        SqlState::DatetimeFieldOverflow,
        format!("cannot {what} time"),
    )
}

/// `time_pl_interval`: months and days say nothing of a time of day.
#[inline]
pub fn time_add(t: i64, v: Interval) -> Result<i64> {
    if !v.is_finite() {
        return Err(infinite("add infinite interval to"));
    }
    Ok(wrapped(t.wrapping_add(v.micros)))
}

/// `time_mi_interval`.
#[inline]
pub fn time_sub(t: i64, v: Interval) -> Result<i64> {
    if !v.is_finite() {
        return Err(infinite("subtract infinite interval from"));
    }
    Ok(wrapped(t.wrapping_sub(v.micros)))
}

/// `interval_time`: an interval's hours as a time of day.
pub fn interval_to_time(v: Interval) -> Result<i64> {
    if !v.is_finite() {
        return Err(infinite("convert infinite interval to"));
    }
    Ok(wrapped(v.micros))
}

/// `timetz_zone` once the offset is known: the same moment by clocks
/// `zone` seconds west of UTC.
#[inline]
pub(crate) fn at_offset(t: TimeTz, zone: i32) -> TimeTz {
    let moved = i64::from(t.zone.wrapping_sub(zone));
    TimeTz {
        micros: wrapped(t.micros + moved * 1_000_000),
        zone,
    }
}

/// `time_timetz`: a time of day today in the session's zone.
pub fn time_to_timetz(t: i64, clock: Clock<'_>) -> Result<TimeTz> {
    let (now, _) = clock.local().map_err(field_error)?;
    let local = now.div_euclid(USECS_PER_DAY) * USECS_PER_DAY + t;
    Ok(TimeTz {
        micros: t,
        zone: super::timestamptz::west_of_local(local, clock.zone),
    })
}
