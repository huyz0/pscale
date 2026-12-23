//! `date` and `timestamp`: days and microseconds since 2000-01-01, the
//! proleptic Gregorian calendar, years before 1 as BC; input through the
//! port of Postgres's `DecodeDateTime`.

use super::Style;
use super::dt_decode::{self, Decoded, Dtype};
pub use super::dt_fields::DateOrder;
use super::dt_fields::{self, Tm};
pub use super::dt_out::{DateOutput, DateStyle, format_date, format_timestamp};
use super::dt_parse::{self, DtErr, Fields};
pub use super::dt_zone::Clock;
use crate::error::{ExecError, Result, SqlState};

/// `DATEVAL_NOEND`: `'infinity'::date`.
pub const DATE_INFINITY: i32 = i32::MAX;
/// `DATEVAL_NOBEGIN`: `'-infinity'::date`.
pub const DATE_NEG_INFINITY: i32 = i32::MIN;
/// `DT_NOEND`: `'infinity'::timestamp`.
pub const TS_INFINITY: i64 = i64::MAX;
/// `DT_NOBEGIN`: `'-infinity'::timestamp`.
pub const TS_NEG_INFINITY: i64 = i64::MIN;
/// Microseconds per day.
pub const USECS_PER_DAY: i64 = 86_400_000_000;

/// Julian day of 2000-01-01 (`POSTGRES_EPOCH_JDATE`).
pub(super) const EPOCH_JD: i64 = 2_451_545;
/// `MIN_TIMESTAMP`: 4714-11-24 00:00:00 BC.
const MIN_TIMESTAMP: i64 = -211_813_488_000_000_000;
/// One past the last valid date's Julian day (`DATETIME_MIN_JULIAN` .. `DATE_END_JULIAN`).
const DATE_END_JD: i64 = 2_147_483_494;
/// One past the last valid timestamp's Julian day (294277-01-01).
const TIMESTAMP_END_JD: i64 = 109_203_528;

/// `'epoch'::timestamp`: 1970-01-01.
pub(super) const EPOCH_US: i64 = -10_957 * USECS_PER_DAY;

/// Whether `t` is neither infinity.
#[inline]
pub(crate) fn is_finite(t: i64) -> bool {
    t != TS_INFINITY && t != TS_NEG_INFINITY
}

/// `IS_VALID_TIMESTAMP`.
#[inline]
pub(crate) fn valid(t: i64) -> bool {
    (MIN_TIMESTAMP..(TIMESTAMP_END_JD - EPOCH_JD) * USECS_PER_DAY).contains(&t)
}

/// `(year, month, day)` of days since 2000-01-01, within 2^31 of it; year 0
/// is 1 BC. Cassio Neri and Lorenz Schneider's algorithm, "Euclidean affine
/// functions and their application to calendar algorithms" (2022).
#[inline]
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    /// 400 years each, enough to count every day from zero.
    const ERAS: i64 = 15_000;
    // Since March 1 of a year that starts an era.
    let n = (days + 10_957 + 719_468 + ERAS * 146_097) as u64;
    let of_century = 4 * n + 3;
    let century = of_century / 146_097;
    let of_year = u64::from((of_century % 146_097) as u32 | 3) * 2_939_745;
    let year_day = (of_year as u32) / 2_939_745 / 4;
    let year = (100 * century + (of_year >> 32)) as i64 - ERAS * 400;
    let of_month = 2_141 * year_day + 197_913;
    let (month, day) = (of_month >> 16, (of_month & 0xffff) / 2_141 + 1);
    // January or February, of the next year. No branch: which it is, is
    // anyone's guess.
    let next = u32::from(year_day >= 306);
    (year + i64::from(next), month - 12 * next, day)
}

/// `DateTimeParseError` for `datatype` and input `s`.
pub(super) fn parse_error(e: DtErr, f: Option<&Fields>, datatype: &str, s: &[u8]) -> ExecError {
    let s = String::from_utf8_lossy(s);
    match e {
        DtErr::FieldOverflow | DtErr::MdFieldOverflow => {
            let hint = matches!(e, DtErr::MdFieldOverflow)
                .then_some("Perhaps you need a different \"datestyle\" setting.");
            ExecError {
                hint: hint.map(Into::into),
                ..ExecError::new(
                    SqlState::DatetimeFieldOverflow,
                    format!("date/time field value out of range: \"{s}\""),
                )
            }
        }
        DtErr::IntervalOverflow => ExecError::new(
            SqlState::IntervalFieldOverflow,
            format!("interval field value out of range: \"{s}\""),
        ),
        DtErr::TzDispOverflow => ExecError::new(
            SqlState::InvalidTimeZoneDisplacementValue,
            format!("time zone displacement out of range: \"{s}\""),
        ),
        DtErr::BadTimezone(i) => {
            let name = f.map(|f| String::from_utf8_lossy(f.get(i)).into_owned());
            ExecError::new(
                SqlState::InvalidParameterValue,
                format!("time zone \"{}\" not recognized", name.unwrap_or_default()),
            )
        }
        DtErr::NoClock => {
            ExecError::unsupported(format!("{datatype} input \"{s}\" without the current time"))
        }
        DtErr::BadFormat => ExecError::new(
            SqlState::InvalidDatetimeFormat,
            format!("invalid input syntax for type {datatype}: \"{s}\""),
        ),
    }
}

/// `ParseDateTime` then `DecodeDateTime`, errors as `DateTimeParseError`.
pub(super) fn decode_input(
    s: &[u8],
    buflen: usize,
    datatype: &str,
    style: &Style,
    now: Option<i64>,
) -> Result<(Fields, Decoded)> {
    let f = dt_parse::parse(s, buflen).map_err(|e| parse_error(e, None, datatype, s))?;
    let d = dt_decode::decode(&f, style.date.order, style.clock(now));
    let d = d.map_err(|e| parse_error(e, Some(&f), datatype, s))?;
    Ok((f, d))
}

/// The error of a function that needs the current time, without it.
#[cold]
pub(super) fn field_error(_: DtErr) -> ExecError {
    ExecError::unsupported("the current time")
}

/// `IS_VALID_JULIAN`.
pub(super) fn valid_julian(y: i32, m: i32) -> bool {
    (y > -4713 || (y == -4713 && m >= 11)) && (y < 5_874_898 || (y == 5_874_898 && m < 6))
}

pub(super) fn out_of_range(what: &str, s: &[u8]) -> ExecError {
    ExecError::new(
        SqlState::DatetimeFieldOverflow,
        format!("{what} out of range: \"{}\"", String::from_utf8_lossy(s)),
    )
}

/// `date_in`: every form Postgres's `DecodeDateTime` reads, the style's
/// order for ambiguous numeric dates; `now` (microseconds since
/// 2000-01-01 UTC) for `today`, `yesterday`, `tomorrow` and `now`.
pub fn parse_date(s: &str, style: &Style, now: Option<i64>) -> Result<i32> {
    date_in(s.as_bytes(), style, now)
}

/// Digits `s[at..at + n]` as a number, or `None`.
#[inline]
pub(super) fn digits(s: &[u8], at: usize, n: usize) -> Option<i32> {
    let mut v = 0i32;
    for &c in s.get(at..at + n)? {
        let d = c.wrapping_sub(b'0');
        if d > 9 {
            return None;
        }
        v = v * 10 + i32::from(d);
    }
    Some(v)
}

/// `YYYY-MM-DD` exactly, a valid date of a year from 1: what
/// `DecodeDateTime` makes of it under every `DateOrder` (a four-digit
/// first field is the year). Anything else, errors included, takes the
/// full decoder.
#[inline]
pub(super) fn iso_date(s: &[u8]) -> Option<(i32, i32, i32)> {
    if s.len() < 10 || s[4] != b'-' || s[7] != b'-' {
        return None;
    }
    let (y, m, d) = (digits(s, 0, 4)?, digits(s, 5, 2)?, digits(s, 8, 2)?);
    (y >= 1 && (1..=12).contains(&m) && d >= 1 && d <= dt_fields::days_in(y, m))
        .then_some((y, m, d))
}

/// `HH:MM:SS[.f{1,6}]` exactly, below 24:00:00, as microseconds.
#[inline]
pub(super) fn iso_time(s: &[u8]) -> Option<i64> {
    match iso_clock(s)? {
        (t, []) => Some(t),
        _ => None,
    }
}

/// `YYYY-MM-DD HH:MM:SS[.f{1,6}]` in microseconds since 2000-01-01, and
/// what follows.
#[inline]
pub(super) fn iso_timestamp(s: &[u8]) -> Option<(i64, &[u8])> {
    if s.len() < 19 || !matches!(s[10], b' ' | b'T') {
        return None;
    }
    let (y, m, d) = iso_date(&s[..10])?;
    let (time, rest) = iso_clock(&s[11..])?;
    let date = i64::from(dt_fields::date2j(y, m, d)) - EPOCH_JD;
    Some((date * USECS_PER_DAY + time, rest))
}

/// A time of day at the start of `s`, and what follows.
#[inline]
pub(super) fn iso_clock(s: &[u8]) -> Option<(i64, &[u8])> {
    if s.len() < 8 || s[2] != b':' || s[5] != b':' {
        return None;
    }
    let (h, mi, sec) = (digits(s, 0, 2)?, digits(s, 3, 2)?, digits(s, 6, 2)?);
    if h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let (mut us, mut end) = (0, 8);
    if s.get(8) == Some(&b'.') {
        let n = s[9..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=6).contains(&n) {
            return None;
        }
        us = i64::from(digits(s, 9, n)?) * 10i64.pow(6 - n as u32);
        end = 9 + n;
    }
    let secs = i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(sec);
    Some((secs * 1_000_000 + us, &s[end..]))
}

/// `parse_date` of a column's bytes.
pub fn date_in(s: &[u8], style: &Style, now: Option<i64>) -> Result<i32> {
    if s.len() == 10
        && let Some((y, m, d)) = iso_date(s)
    {
        return Ok(dt_fields::date2j(y, m, d) - EPOCH_JD as i32);
    }
    let (_, d) = decode_input(s, dt_parse::MAX_DATE_LEN + 1, "date", style, now)?;
    let tm = d.tm;
    let (y, m, d) = match d.dtype {
        Dtype::Date => (tm.year, tm.mon, tm.mday),
        Dtype::Epoch => (1970, 1, 1),
        Dtype::Late => return Ok(DATE_INFINITY),
        Dtype::Early => return Ok(DATE_NEG_INFINITY),
    };
    if !valid_julian(y, m) {
        return Err(out_of_range("date", s));
    }
    let date = i64::from(dt_fields::date2j(y, m, d)) - EPOCH_JD;
    valid_date(date).ok_or_else(|| out_of_range("date", s))
}

/// `timestamp_in`, as `parse_date` reads its input.
pub fn parse_timestamp(s: &str, style: &Style, now: Option<i64>) -> Result<i64> {
    timestamp_in(s.as_bytes(), style, now)
}

/// `parse_timestamp` of a column's bytes.
pub fn timestamp_in(s: &[u8], style: &Style, now: Option<i64>) -> Result<i64> {
    if let Some((t, [])) = iso_timestamp(s) {
        return Ok(t);
    }
    let buflen = dt_parse::MAX_DATE_LEN + dt_parse::MAX_FIELDS;
    let (_, d) = decode_input(s, buflen, "timestamp", style, now)?;
    match d.dtype {
        Dtype::Date => micros_of(&d.tm, 0).ok_or_else(|| out_of_range("timestamp", s)),
        Dtype::Epoch => Ok(EPOCH_US),
        Dtype::Late => Ok(TS_INFINITY),
        Dtype::Early => Ok(TS_NEG_INFINITY),
    }
}

/// `date2j` less 2000-01-01, of a date in the range of `date`.
pub(super) fn days_of(year: i32, month: i32, day: i32) -> Option<i32> {
    valid_julian(year, month).then(|| dt_fields::date2j(year, month, day) - EPOCH_JD as i32)
}

/// `tm2timestamp`, of clocks `west` seconds behind UTC; `None` out of
/// range.
pub(super) fn micros_of(tm: &Tm, west: i32) -> Option<i64> {
    let date = i64::from(days_of(tm.year, tm.mon, tm.mday)?);
    let time = ((i64::from(tm.hour) * 60 + i64::from(tm.min)) * 60 + i64::from(tm.sec)) * 1_000_000
        + i64::from(tm.fsec);
    let t = date.checked_mul(USECS_PER_DAY)?.checked_add(time)?;
    let t = t.checked_add(i64::from(west) * 1_000_000)?;
    valid(t).then_some(t)
}

/// `AdjustTimestampForTypmod`: `t` rounded to `precision` fractional
/// digits, half away from zero; infinities and precision 6 unchanged.
pub fn round_timestamp(t: i64, precision: i32) -> Result<i64> {
    if t == TS_INFINITY || t == TS_NEG_INFINITY || precision == 6 || precision < 0 {
        return Ok(t);
    }
    if precision > 6 {
        return Err(ExecError::new(
            SqlState::InvalidParameterValue,
            format!("timestamp({precision}) precision must be between 0 and 6"),
        ));
    }
    let scale = 10i64.pow(6 - precision as u32);
    let offset = scale / 2;
    Ok(if t >= 0 {
        (t + offset) / scale * scale
    } else {
        -((-t + offset) / scale * scale)
    })
}

/// `timestamp` to `date`: the day, infinities kept.
pub fn timestamp_to_date(us: i64) -> i32 {
    match us {
        TS_INFINITY => DATE_INFINITY,
        TS_NEG_INFINITY => DATE_NEG_INFINITY,
        _ => us.div_euclid(USECS_PER_DAY) as i32,
    }
}

/// `datetime_timestamp`: a date and a time of day.
#[inline]
pub(crate) fn date_and_time(days: i32, time: i64) -> Result<i64> {
    let day = date_to_timestamp(days)?;
    if !is_finite(day) {
        return Ok(day);
    }
    let t = day + time;
    if valid(t) {
        Ok(t)
    } else {
        Err(super::timestamptz::out_of_range())
    }
}

/// `datetimetz_timestamptz`: a date and a time of day in its zone.
#[inline]
pub(crate) fn date_and_timetz(days: i32, time: crate::types::TimeTz) -> Result<i64> {
    let day = date_to_timestamp(days)?;
    if !is_finite(day) {
        return Ok(day);
    }
    let t = day + time.micros + i64::from(time.zone) * 1_000_000;
    if valid(t) {
        Ok(t)
    } else {
        Err(date_out_of_range())
    }
}

/// `days`, if a finite date (`IS_VALID_DATE`).
#[inline]
pub(crate) fn valid_date(days: i64) -> Option<i32> {
    (-EPOCH_JD..DATE_END_JD - EPOCH_JD)
        .contains(&days)
        .then_some(days as i32)
}

#[cold]
pub(super) fn date_out_of_range() -> ExecError {
    ExecError::new(
        SqlState::DatetimeFieldOverflow,
        "date out of range for timestamp",
    )
}

/// `date` to `timestamp`: midnight, infinities kept; `22008` past the
/// timestamp range.
pub fn date_to_timestamp(days: i32) -> Result<i64> {
    match days {
        DATE_INFINITY => Ok(TS_INFINITY),
        DATE_NEG_INFINITY => Ok(TS_NEG_INFINITY),
        _ if i64::from(days) + EPOCH_JD >= TIMESTAMP_END_JD => Err(date_out_of_range()),
        _ => Ok(i64::from(days) * USECS_PER_DAY),
    }
}
