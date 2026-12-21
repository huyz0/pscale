//! `date` and `timestamp`: days and microseconds since 2000-01-01, the
//! proleptic Gregorian calendar, years before 1 as BC; input through the
//! port of Postgres's `DecodeDateTime`, output in every `DateStyle`.

use super::dt_decode::{self, Dtype};
pub use super::dt_fields::DateOrder;
use super::dt_fields::{self, Tm};
use super::dt_parse::{self, DtErr, Fields};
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
const EPOCH_JD: i64 = 2_451_545;
/// `MIN_TIMESTAMP`: 4714-11-24 00:00:00 BC.
const MIN_TIMESTAMP: i64 = -211_813_488_000_000_000;
/// One past the last valid date's Julian day (`DATETIME_MIN_JULIAN` .. `DATE_END_JULIAN`).
const DATE_END_JD: i64 = 2_147_483_494;
/// One past the last valid timestamp's Julian day (294277-01-01).
const TIMESTAMP_END_JD: i64 = 109_203_528;

/// Days since 2000-01-01 of a proleptic Gregorian date; year 0 is 1 BC.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    // Howard Hinnant's algorithm, epoch 1970-01-01, then shifted.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 - 10_957
}

/// `(year, month, day)` of days since 2000-01-01; year 0 is 1 BC.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 10_957 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `DateStyle`'s output style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DateOutput {
    /// `ISO`: `1999-01-08 04:05:06`, the default.
    #[default]
    Iso,
    /// `Postgres`: `Fri Jan 08 04:05:06 1999`; dates `01-08-1999`.
    Postgres,
    /// `SQL`: `01/08/1999 04:05:06`.
    Sql,
    /// `German`: `08.01.1999 04:05:06`.
    German,
}

/// The `DateStyle` setting: output style and the field order input reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DateStyle {
    /// How dates and timestamps are written.
    pub output: DateOutput,
    /// How ambiguous numeric dates are read, and the SQL and Postgres
    /// styles' day/month order.
    pub order: DateOrder,
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn push2(out: &mut String, v: u32) {
    out.push(char::from(b'0' + (v / 10 % 10) as u8));
    out.push(char::from(b'0' + (v % 10) as u8));
}

/// `pg_ultostr_zeropad(year, 4)` of a year as written (BC counted from 1).
fn push_year(out: &mut String, y: i64) {
    let year = (if y <= 0 { 1 - y } else { y }) as u64;
    let mut digits = [0u8; 20];
    let mut n = 0;
    let mut v = year;
    while v > 0 || n < 4 {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    out.extend(digits[..n].iter().rev().map(|&d| char::from(d)));
}

/// The day and month in the order `DateOrder` writes them, `sep` between.
fn push_md(out: &mut String, style: DateStyle, m: u32, d: u32, sep: char) {
    let (a, b) = if style.order == DateOrder::Dmy {
        (d, m)
    } else {
        (m, d)
    };
    push2(out, a);
    out.push(sep);
    push2(out, b);
}

/// `EncodeDateOnly`'s date part, without ` BC`.
fn push_date(out: &mut String, style: DateStyle, y: i64, m: u32, d: u32) {
    match style.output {
        DateOutput::Iso => {
            push_year(out, y);
            out.push('-');
            push2(out, m);
            out.push('-');
            push2(out, d);
        }
        DateOutput::Sql => {
            push_md(out, style, m, d, '/');
            out.push('/');
            push_year(out, y);
        }
        DateOutput::German => {
            push2(out, d);
            out.push('.');
            push2(out, m);
            out.push('.');
            push_year(out, y);
        }
        DateOutput::Postgres => {
            push_md(out, style, m, d, '-');
            out.push('-');
            push_year(out, y);
        }
    }
}

/// `date_out`: `EncodeSpecialDate` or `EncodeDateOnly` in `style`.
pub fn format_date(days: i32, style: DateStyle, out: &mut String) {
    match days {
        DATE_INFINITY => out.push_str("infinity"),
        DATE_NEG_INFINITY => out.push_str("-infinity"),
        _ => {
            let (y, m, d) = civil_from_days(i64::from(days));
            push_date(out, style, y, m, d);
            if y <= 0 {
                out.push_str(" BC");
            }
        }
    }
}

/// `AppendTimestampSeconds`: two digits, then up to six fraction digits
/// without trailing zeros.
fn push_seconds(out: &mut String, secs: u32, frac: i64) {
    push2(out, secs);
    if frac != 0 {
        out.push('.');
        let mut f = frac;
        let mut width = 6;
        while f % 10 == 0 {
            f /= 10;
            width -= 1;
        }
        let mut div = 10i64.pow(width - 1);
        while div > 0 {
            out.push(char::from(b'0' + (f / div % 10) as u8));
            div /= 10;
        }
    }
}

/// `timestamp_out`: `EncodeSpecialTimestamp` or `EncodeDateTime` in
/// `style`, without a time zone.
pub fn format_timestamp(us: i64, style: DateStyle, out: &mut String) {
    match us {
        TS_INFINITY => return out.push_str("infinity"),
        TS_NEG_INFINITY => return out.push_str("-infinity"),
        _ => {}
    }
    let days = us.div_euclid(USECS_PER_DAY);
    let tod = us.rem_euclid(USECS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    let secs = (tod / 1_000_000) as u32;
    let time = |out: &mut String| {
        push2(out, secs / 3600);
        out.push(':');
        push2(out, secs / 60 % 60);
        out.push(':');
        push_seconds(out, secs % 60, tod % 1_000_000);
    };
    if style.output == DateOutput::Postgres {
        // `j2day`: 2000-01-01 was a Saturday.
        out.push_str(DAYS[(days + 6).rem_euclid(7) as usize]);
        out.push(' ');
        let month = MONTHS[m as usize - 1];
        if style.order == DateOrder::Dmy {
            push2(out, d);
            out.push(' ');
            out.push_str(month);
        } else {
            out.push_str(month);
            out.push(' ');
            push2(out, d);
        }
        out.push(' ');
        time(out);
        out.push(' ');
        push_year(out, y);
    } else {
        push_date(out, style, y, m, d);
        out.push(' ');
        time(out);
    }
    if y <= 0 {
        out.push_str(" BC");
    }
}

/// `DateTimeParseError` for `datatype` and input `s`.
fn parse_error(e: DtErr, f: Option<&Fields>, datatype: &str, s: &[u8]) -> ExecError {
    let s = String::from_utf8_lossy(s);
    match e {
        DtErr::FieldOverflow | DtErr::MdFieldOverflow => ExecError::new(
            SqlState::DatetimeFieldOverflow,
            format!("date/time field value out of range: \"{s}\""),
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
fn decode_input(
    s: &[u8],
    buflen: usize,
    datatype: &str,
    style: DateStyle,
    now: Option<i64>,
) -> Result<(Dtype, Tm)> {
    let f = dt_parse::parse(s, buflen).map_err(|e| parse_error(e, None, datatype, s))?;
    dt_decode::decode(&f, style.order, now).map_err(|e| parse_error(e, Some(&f), datatype, s))
}

/// `IS_VALID_JULIAN`.
fn valid_julian(y: i32, m: i32) -> bool {
    (y > -4713 || (y == -4713 && m >= 11)) && (y < 5_874_898 || (y == 5_874_898 && m < 6))
}

fn out_of_range(what: &str, s: &[u8]) -> ExecError {
    ExecError::new(
        SqlState::DatetimeFieldOverflow,
        format!("{what} out of range: \"{}\"", String::from_utf8_lossy(s)),
    )
}

/// `date_in`: every form Postgres's `DecodeDateTime` reads, `style.order`
/// for ambiguous numeric dates; `now` (local microseconds since
/// 2000-01-01) for `today`, `yesterday`, `tomorrow` and `now`.
pub fn parse_date(s: &str, style: DateStyle, now: Option<i64>) -> Result<i32> {
    date_in(s.as_bytes(), style, now)
}

/// Digits `s[at..at + n]` as a number, or `None`.
#[inline]
fn digits(s: &[u8], at: usize, n: usize) -> Option<i32> {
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
fn iso_date(s: &[u8]) -> Option<(i32, i32, i32)> {
    if s.len() < 10 || s[4] != b'-' || s[7] != b'-' {
        return None;
    }
    let (y, m, d) = (digits(s, 0, 4)?, digits(s, 5, 2)?, digits(s, 8, 2)?);
    (y >= 1 && (1..=12).contains(&m) && d >= 1 && d <= dt_fields::days_in(y, m))
        .then_some((y, m, d))
}

/// `HH:MM:SS[.f{1,6}]` exactly, below 24:00:00, as microseconds.
#[inline]
fn iso_time(s: &[u8]) -> Option<i64> {
    if s.len() < 8 || s[2] != b':' || s[5] != b':' {
        return None;
    }
    let (h, mi, sec) = (digits(s, 0, 2)?, digits(s, 3, 2)?, digits(s, 6, 2)?);
    if h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let mut us = 0;
    if s.len() > 8 {
        let n = s.len() - 9;
        if s[8] != b'.' || !(1..=6).contains(&n) {
            return None;
        }
        us = i64::from(digits(s, 9, n)?) * 10i64.pow(6 - n as u32);
    }
    Some((i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(sec)) * 1_000_000 + us)
}

/// `parse_date` of a column's bytes.
pub fn date_in(s: &[u8], style: DateStyle, now: Option<i64>) -> Result<i32> {
    if s.len() == 10
        && let Some((y, m, d)) = iso_date(s)
    {
        return Ok(dt_fields::date2j(y, m, d) - EPOCH_JD as i32);
    }
    let (dtype, tm) = decode_input(s, dt_parse::MAX_DATE_LEN + 1, "date", style, now)?;
    let (y, m, d) = match dtype {
        Dtype::Date => (tm.year, tm.mon, tm.mday),
        Dtype::Epoch => (1970, 1, 1),
        Dtype::Late => return Ok(DATE_INFINITY),
        Dtype::Early => return Ok(DATE_NEG_INFINITY),
    };
    if !valid_julian(y, m) {
        return Err(out_of_range("date", s));
    }
    let date = i64::from(dt_fields::date2j(y, m, d)) - EPOCH_JD;
    if !(-EPOCH_JD..DATE_END_JD - EPOCH_JD).contains(&date) {
        return Err(out_of_range("date", s));
    }
    Ok(date as i32)
}

/// `timestamp_in`, as `parse_date` reads its input.
pub fn parse_timestamp(s: &str, style: DateStyle, now: Option<i64>) -> Result<i64> {
    timestamp_in(s.as_bytes(), style, now)
}

/// `parse_timestamp` of a column's bytes.
pub fn timestamp_in(s: &[u8], style: DateStyle, now: Option<i64>) -> Result<i64> {
    if s.len() >= 19
        && matches!(s[10], b' ' | b'T')
        && let Some((y, m, d)) = iso_date(&s[..10])
        && let Some(tod) = iso_time(&s[11..])
    {
        let date = i64::from(dt_fields::date2j(y, m, d)) - EPOCH_JD;
        return Ok(date * USECS_PER_DAY + tod);
    }
    let buflen = dt_parse::MAX_DATE_LEN + dt_parse::MAX_FIELDS;
    let (dtype, tm) = decode_input(s, buflen, "timestamp", style, now)?;
    match dtype {
        Dtype::Date => {}
        Dtype::Epoch => return Ok(-10_957 * USECS_PER_DAY),
        Dtype::Late => return Ok(TS_INFINITY),
        Dtype::Early => return Ok(TS_NEG_INFINITY),
    }
    // `tm2timestamp`.
    if !valid_julian(tm.year, tm.mon) {
        return Err(out_of_range("timestamp", s));
    }
    let date = i64::from(dt_fields::date2j(tm.year, tm.mon, tm.mday)) - EPOCH_JD;
    let time = ((i64::from(tm.hour) * 60 + i64::from(tm.min)) * 60 + i64::from(tm.sec)) * 1_000_000
        + i64::from(tm.fsec);
    let Some(t) = date
        .checked_mul(USECS_PER_DAY)
        .and_then(|t| t.checked_add(time))
    else {
        return Err(out_of_range("timestamp", s));
    };
    if (t < 0 && date > 0) || (t > 0 && date < -1) {
        return Err(out_of_range("timestamp", s));
    }
    if !(MIN_TIMESTAMP..(TIMESTAMP_END_JD - EPOCH_JD) * USECS_PER_DAY).contains(&t) {
        return Err(out_of_range("timestamp", s));
    }
    Ok(t)
}

/// `AdjustTimestampForTypmod`: `t` rounded to `precision` fractional
/// digits, half away from zero; infinities and precision 6 unchanged.
pub fn round_timestamp(t: i64, precision: i32) -> Result<i64> {
    if t == TS_INFINITY || t == TS_NEG_INFINITY || precision == 6 {
        return Ok(t);
    }
    if !(0..6).contains(&precision) {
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

/// `date` to `timestamp`: midnight, infinities kept; `22008` past the
/// timestamp range.
pub fn date_to_timestamp(days: i32) -> Result<i64> {
    match days {
        DATE_INFINITY => Ok(TS_INFINITY),
        DATE_NEG_INFINITY => Ok(TS_NEG_INFINITY),
        _ if i64::from(days) + EPOCH_JD >= TIMESTAMP_END_JD => Err(ExecError::new(
            SqlState::DatetimeFieldOverflow,
            "date out of range for timestamp",
        )),
        _ => Ok(i64::from(days) * USECS_PER_DAY),
    }
}
