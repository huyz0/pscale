//! `timestamptz`: microseconds since 2000-01-01 UTC, read and written as
//! clocks of a time zone show them; the arithmetic it shares with
//! `timestamp`, and `AT TIME ZONE` (`timestamp.c`).

use super::Style;
use super::datetime::{
    self, DATE_INFINITY, DATE_NEG_INFINITY, DateOutput, EPOCH_US, TS_INFINITY, TS_NEG_INFINITY,
    USECS_PER_DAY, civil_from_days, is_finite, parse_error, valid,
};
use super::dt_decode::Dtype;
use super::dt_fields::days_in;
use super::dt_out;
use super::dt_out::{DateStyle, format_local, push_offset};
use super::dt_parse;
use super::dt_tables::{Abbrev, abbrev};
use super::dt_zone::{Clock, EPOCH_SECONDS, unix_seconds};
use super::tz::Zone;
use crate::error::{ExecError, Result, SqlState};
use crate::types::Interval;

const NAME: &str = "timestamp with time zone";

#[cold]
pub(crate) fn out_of_range() -> ExecError {
    ExecError::new(SqlState::DatetimeFieldOverflow, "timestamp out of range")
}

/// `t` if a timestamp may hold it.
#[inline]
fn checked(t: i64) -> Result<i64> {
    if valid(t) { Ok(t) } else { Err(out_of_range()) }
}

/// Seconds west of UTC in `zone` when its clocks showed `local`,
/// microseconds since 2000-01-01.
#[inline]
pub(super) fn west_of_local(local: i64, zone: &Zone) -> i32 {
    -zone.of_local(unix_seconds(local)).offset
}

/// What clocks of `zone` show at `t`.
#[inline]
pub(super) fn local_of(t: i64, zone: &Zone) -> i64 {
    t + i64::from(zone.offset_at(unix_seconds(t))) * 1_000_000
}

/// When clocks of `zone` showed `local`.
#[inline]
pub(super) fn utc_of(local: i64, zone: &Zone) -> i64 {
    local + i64::from(west_of_local(local, zone)) * 1_000_000
}

/// `timestamptz_in`.
pub fn timestamptz_in(s: &[u8], style: &Style, now: Option<i64>) -> Result<i64> {
    if let Some((local, rest)) = datetime::iso_timestamp(s) {
        // `+hh`, `-hh:mm` or no zone: what this function writes.
        let t = match dt_parse::short_offset(rest) {
            Some(east) => local - i64::from(east) * 1_000_000,
            None if rest.is_empty() => utc_of(local, &style.zone),
            None => return decode(s, style, now),
        };
        if valid(t) {
            return Ok(t);
        }
    }
    decode(s, style, now)
}

/// [`timestamptz_in`] of any form.
fn decode(s: &[u8], style: &Style, now: Option<i64>) -> Result<i64> {
    let buflen = dt_parse::MAX_DATE_LEN + dt_parse::MAX_FIELDS;
    let (f, d) = datetime::decode_input(s, buflen, NAME, style, now)?;
    match d.dtype {
        Dtype::Date => {}
        Dtype::Epoch => return Ok(EPOCH_US),
        Dtype::Late => return Ok(TS_INFINITY),
        Dtype::Early => return Ok(TS_NEG_INFINITY),
    }
    let west = d.place.west(&d.tm, &f, style.clock(now));
    let west = west.map_err(|e| parse_error(e, Some(&f), NAME, s))?;
    datetime::micros_of(&d.tm, west).ok_or_else(|| datetime::out_of_range("timestamp", s))
}

/// `timestamptz_out`: ISO style writes the offset, the others the zone's
/// abbreviation.
pub fn format_timestamptz(t: i64, style: &Style, out: &mut String) {
    format_in_zone(t, style.date, &style.zone, out);
}

/// The same in another style than the session's.
pub(crate) fn format_in_zone(t: i64, style: DateStyle, zone: &Zone, out: &mut String) {
    if !is_finite(t) {
        return datetime::format_timestamp(t, style, out);
    }
    if matches!(style.output, DateOutput::Iso | DateOutput::Xsd) {
        let offset = zone.offset_at(unix_seconds(t));
        let local = t + i64::from(offset) * 1_000_000;
        let minutes = style.output == DateOutput::Xsd;
        format_local(local, style, out, |out| push_offset(out, offset, minutes));
    } else {
        let at = zone.at(unix_seconds(t));
        let local = t + i64::from(at.offset) * 1_000_000;
        format_local(local, style, out, |out| {
            out.push(' ');
            // `MAXTZLEN`.
            let name = at.abbreviation;
            out.push_str(name.get(..10).unwrap_or(name));
        });
    }
}

/// `timeofday`: `Tue Dec 22 15:07:00.000100 2026 UTC`.
pub(crate) fn push_time_of_day(t: i64, zone: &Zone, out: &mut String) {
    let at = zone.at(unix_seconds(t));
    let local = t + i64::from(at.offset) * 1_000_000;
    dt_out::push_clock(local, out);
    out.push(' ');
    out.push_str(at.abbreviation);
}

/// `timestamp2timestamptz`.
#[inline]
pub fn from_timestamp(local: i64, zone: &Zone) -> Result<i64> {
    if !is_finite(local) {
        return Ok(local);
    }
    checked(utc_of(local, zone))
}

/// `timestamp2timestamptz_opt_overflow`: what `local` compares as; past
/// the range, a time beside the infinity.
#[inline]
pub(crate) fn comparable(local: i64, zone: &Zone) -> i64 {
    if !is_finite(local) {
        return local;
    }
    let t = utc_of(local, zone);
    match valid(t) {
        true => t,
        false if t < 0 => TS_NEG_INFINITY + 1,
        false => TS_INFINITY - 1,
    }
}

/// `timestamptz2timestamp`.
#[inline]
pub fn to_timestamp(t: i64, zone: &Zone) -> Result<i64> {
    if !is_finite(t) {
        return Ok(t);
    }
    checked(local_of(t, zone))
}

/// `date2timestamptz`: midnight in `zone`.
#[inline]
pub fn from_date(days: i32, zone: &Zone) -> Result<i64> {
    let local = datetime::date_to_timestamp(days)?;
    if !is_finite(local) {
        return Ok(local);
    }
    let t = utc_of(local, zone);
    if valid(t) {
        Ok(t)
    } else {
        Err(datetime::date_out_of_range())
    }
}

/// `timestamptz_date`.
#[inline]
pub fn to_date(t: i64, zone: &Zone) -> i32 {
    match t {
        TS_INFINITY => DATE_INFINITY,
        TS_NEG_INFINITY => DATE_NEG_INFINITY,
        _ => local_of(t, zone).div_euclid(USECS_PER_DAY) as i32,
    }
}

/// `timestamptz_time` and `timestamptz_timetz`: the time of day and the
/// seconds west of UTC; `None` of an infinity.
#[inline]
pub fn time_of(t: i64, zone: &Zone) -> Option<(i64, i32)> {
    is_finite(t).then(|| {
        let offset = zone.offset_at(unix_seconds(t));
        let local = t + i64::from(offset) * 1_000_000;
        (local.rem_euclid(USECS_PER_DAY), -offset)
    })
}

/// `local` moved by months, to the month's last day at most; `None` out of
/// range.
fn add_months(local: i64, months: i32) -> Option<i64> {
    let (days, time) = (
        local.div_euclid(USECS_PER_DAY),
        local.rem_euclid(USECS_PER_DAY),
    );
    let (year, month, day) = civil_from_days(days);
    let months = i32::try_from(month).ok()?.checked_add(months)?;
    let (years, month) = ((months - 1).div_euclid(12), (months - 1).rem_euclid(12) + 1);
    let year = i32::try_from(year).ok()?.checked_add(years)?;
    let day = i32::try_from(day).ok()?.min(days_in(year, month));
    let days = datetime::days_of(year, month, day)?;
    i64::from(days)
        .checked_mul(USECS_PER_DAY)?
        .checked_add(time)
}

/// `local` moved by days; `None` out of range. `first` is the earliest
/// Julian day.
fn add_days(local: i64, days: i32, first: i64) -> Option<i64> {
    // The days alone may be more than an `i64` of microseconds holds.
    let to = i128::from(local) + i128::from(days) * i128::from(USECS_PER_DAY);
    let to = i64::try_from(to).ok()?;
    (to >= (first - datetime::EPOCH_JD) * USECS_PER_DAY).then_some(to)
}

/// `timestamp_pl_interval`, and `timestamptz_pl_interval` in `zone`: months
/// and days are of the zone's calendar, hours are passing time.
#[inline]
pub fn add(t: i64, v: Interval, zone: Option<&Zone>) -> Result<i64> {
    if !v.is_finite() {
        let end = if v == Interval::INFINITY {
            TS_INFINITY
        } else {
            TS_NEG_INFINITY
        };
        return if is_finite(t) || t == end {
            Ok(end)
        } else {
            Err(out_of_range())
        };
    }
    if !is_finite(t) {
        return Ok(t);
    }
    let mut t = t;
    if v.months != 0 {
        t = moved(t, zone, |local| add_months(local, v.months))?;
    }
    if v.days != 0 {
        // A zone behind UTC may show the day before the first.
        let first = if zone.is_some() { -1 } else { 0 };
        t = moved(t, zone, |local| add_days(local, v.days, first))?;
    }
    checked(t.checked_add(v.micros).ok_or_else(out_of_range)?)
}

/// `t` moved by `f` on the clocks of `zone`.
#[inline]
fn moved(t: i64, zone: Option<&Zone>, f: impl Fn(i64) -> Option<i64>) -> Result<i64> {
    let to = match zone {
        Some(zone) => f(local_of(t, zone)).map(|local| utc_of(local, zone)),
        None => f(t),
    };
    checked(to.ok_or_else(out_of_range)?)
}

/// `timestamp_mi_interval` and `timestamptz_mi_interval`.
#[inline]
pub fn sub(t: i64, v: Interval, zone: Option<&Zone>) -> Result<i64> {
    add(t, super::interval::neg(v)?, zone)
}

/// `timestamp_mi`: days and hours between two times.
#[inline]
pub fn between(a: i64, b: i64) -> Result<Interval> {
    if is_finite(a) && is_finite(b) {
        let micros = a.checked_sub(b);
        return super::interval::justify_hours(Interval {
            micros: micros.ok_or_else(super::interval::out_of_range)?,
            ..Interval::default()
        });
    }
    if a == b {
        Err(super::interval::out_of_range())
    } else if a == TS_INFINITY || b == TS_NEG_INFINITY {
        Ok(Interval::INFINITY)
    } else {
        Ok(Interval::NEG_INFINITY)
    }
}

/// A zone as `AT TIME ZONE` names it.
#[derive(Clone, Debug)]
pub(crate) enum Named<'a> {
    /// So many seconds east of UTC, by an abbreviation.
    Fixed(i32),
    /// An abbreviation whose meaning changed over time in a zone.
    Dynamic(Zone, &'a [u8]),
    Zone(Zone),
}

/// `DecodeTimezoneName`: abbreviations first, then the zones' names.
pub(crate) fn zone_named(name: &[u8]) -> Result<Named<'_>> {
    let name = &name[..name.len().min(255)];
    let mut low = [0; 64];
    let key = &mut low[..name.len().min(64)];
    key.copy_from_slice(&name[..key.len()]);
    key.make_ascii_lowercase();
    match abbrev(key) {
        Some(Abbrev::Standard(east) | Abbrev::Daylight(east)) => Ok(Named::Fixed(east)),
        Some(Abbrev::Dynamic(zone)) => Ok(Named::Dynamic(zone, name)),
        None => Zone::named(name).map(Named::Zone).ok_or_else(|| {
            let name = String::from_utf8_lossy(name);
            ExecError::new(
                SqlState::InvalidParameterValue,
                format!("time zone \"{name}\" not recognized"),
            )
        }),
    }
}

impl Named<'_> {
    /// Seconds east of UTC at `t`.
    #[inline]
    pub(crate) fn offset_at(&self, t: i64) -> i32 {
        let secs = unix_seconds(t);
        match self {
            Named::Fixed(east) => *east,
            Named::Zone(zone) => zone.offset_at(secs),
            Named::Dynamic(zone, name) => match zone.abbreviated(name, secs) {
                Some(l) => l.offset,
                // By what clocks showed then, as if the date were given.
                None => {
                    let local = secs + i64::from(zone.offset_at(secs));
                    zone.of_local(local).offset
                }
            },
        }
    }

    /// Seconds east of UTC when clocks showed `local`.
    #[inline]
    fn offset_of_local(&self, local: i64) -> i32 {
        let secs = unix_seconds(local);
        match self {
            Named::Fixed(east) => *east,
            Named::Zone(zone) => zone.of_local(secs).offset,
            Named::Dynamic(zone, name) => {
                let offset = zone.of_local(secs).offset;
                zone.abbreviated(name, secs - i64::from(offset))
                    .map_or(offset, |l| l.offset)
            }
        }
    }
}

/// `timestamptz_zone`: what clocks there show at `t`.
#[inline]
pub(crate) fn at_zone(zone: &Named<'_>, t: i64) -> Result<i64> {
    if !is_finite(t) {
        return Ok(t);
    }
    checked(t + i64::from(zone.offset_at(t)) * 1_000_000)
}

/// `timestamp_zone`: when clocks there showed `local`.
#[inline]
pub(crate) fn from_zone(zone: &Named<'_>, local: i64) -> Result<i64> {
    if !is_finite(local) {
        return Ok(local);
    }
    checked(local - i64::from(zone.offset_of_local(local)) * 1_000_000)
}

/// An interval as an offset from UTC: seconds east, of which Postgres
/// keeps the low 32 bits once it has the sign it needs.
pub(crate) fn interval_zone(v: Interval, style: &Style) -> Result<i64> {
    let bad = |what: &str| {
        let mut text = String::new();
        super::interval_out::format_interval(v, style.interval, &mut text);
        ExecError::new(
            SqlState::InvalidParameterValue,
            format!("interval time zone \"{text}\" must {what}"),
        )
    };
    if !v.is_finite() {
        return Err(bad("be finite"));
    }
    if v.months != 0 || v.days != 0 {
        return Err(bad("not include months or days"));
    }
    Ok(v.micros / 1_000_000)
}

/// `dt2local`: a finite time less so many seconds.
#[inline]
pub(crate) fn shifted(t: i64, west: i32) -> Result<i64> {
    checked(t.wrapping_sub(i64::from(west) * 1_000_000))
}

/// The start of the transaction, which `Env` may lack.
pub(crate) fn transaction_start(clock: Clock<'_>) -> Result<i64> {
    clock
        .now
        .ok_or_else(|| datetime::field_error(dt_parse::DtErr::NoClock))
}

const _: () = assert!(EPOCH_SECONDS * 1_000_000 == -EPOCH_US);
