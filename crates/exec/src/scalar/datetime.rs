//! `date` and `timestamp` in ISO form: days and microseconds since
//! 2000-01-01, the proleptic Gregorian calendar, years before 1 as BC.

use crate::error::{ExecError, Result, SqlState};
use crate::types::TypeKind;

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
/// First valid Julian day: 4714-11-24 BC.
const MIN_JD: i64 = 0;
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

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn push_year_date(out: &mut String, y: i64, m: u32, d: u32) {
    let year = if y <= 0 { 1 - y } else { y };
    out.push_str(&format!("{year:04}-{m:02}-{d:02}"));
}

/// `date_out` with `DateStyle = ISO`.
pub fn format_date(days: i32, out: &mut String) {
    match days {
        DATE_INFINITY => out.push_str("infinity"),
        DATE_NEG_INFINITY => out.push_str("-infinity"),
        _ => {
            let (y, m, d) = civil_from_days(i64::from(days));
            push_year_date(out, y, m, d);
            if y <= 0 {
                out.push_str(" BC");
            }
        }
    }
}

/// `timestamp_out` with `DateStyle = ISO`: fractional seconds without
/// trailing zeros.
pub fn format_timestamp(us: i64, out: &mut String) {
    match us {
        TS_INFINITY => return out.push_str("infinity"),
        TS_NEG_INFINITY => return out.push_str("-infinity"),
        _ => {}
    }
    let days = us.div_euclid(USECS_PER_DAY);
    let tod = us.rem_euclid(USECS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    push_year_date(out, y, m, d);
    let secs = tod / 1_000_000;
    let frac = tod % 1_000_000;
    out.push_str(&format!(
        " {:02}:{:02}:{:02}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    ));
    if frac != 0 {
        let f = format!("{frac:06}");
        out.push('.');
        out.push_str(f.trim_end_matches('0'));
    }
    if y <= 0 {
        out.push_str(" BC");
    }
}

fn bad_format(kind: TypeKind, s: &str) -> ExecError {
    ExecError::new(
        SqlState::InvalidDatetimeFormat,
        format!("invalid input syntax for type {}: \"{s}\"", kind.name()),
    )
}

fn field_overflow(s: &str) -> ExecError {
    ExecError::new(
        SqlState::DatetimeFieldOverflow,
        format!("date/time field value out of range: \"{s}\""),
    )
}

fn number(p: &str, digits: std::ops::RangeInclusive<usize>) -> Option<i64> {
    (digits.contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse().ok())?
}

/// Splits off a trailing ` BC` or ` AD`, case-insensitive.
fn era(t: &str) -> (&str, bool) {
    let lower = t.to_ascii_lowercase();
    if let Some(rest) = lower.strip_suffix(" bc") {
        (&t[..rest.len()], true)
    } else if let Some(rest) = lower.strip_suffix(" ad") {
        (&t[..rest.len()], false)
    } else {
        (t, false)
    }
}

/// `YYYY-MM-DD` to days, BC applied; `None` when it is not that shape.
/// A first field of one or two digits is a month, as Postgres's default
/// `DateStyle` (`ISO, MDY`) reads it: `MM-DD-YY[YY]`, a two-digit year
/// below 70 in the 2000s and from 70 in the 1900s (`AdjustYear`).
fn parse_ymd(p: &str, bc: bool, s: &str) -> Result<Option<i64>> {
    let mut it = p.split('-');
    let (Some(a), Some(b), Some(c), None) = (it.next(), it.next(), it.next(), it.next()) else {
        return Ok(None);
    };
    let (y, m, d) = if a.len() <= 2 {
        let (Some(m), Some(d), Some(y)) = (number(a, 1..=2), number(b, 1..=2), number(c, 1..=9))
        else {
            return Ok(None);
        };
        let y = match (c.len(), bc) {
            (1..=2, false) if y < 70 => y + 2000,
            (1..=2, false) => y + 1900,
            _ => y,
        };
        (y, m, d)
    } else {
        let (Some(y), Some(m), Some(d)) = (number(a, 3..=9), number(b, 1..=2), number(c, 1..=2))
        else {
            return Ok(None);
        };
        (y, m, d)
    };
    if y == 0 {
        return Err(field_overflow(s));
    }
    let y = if bc { 1 - y } else { y };
    let (m, d) = (m as u32, d as u32);
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return Err(field_overflow(s));
    }
    Ok(Some(days_from_civil(y, m, d)))
}

/// `HH:MM[:SS[.frac]]` as microseconds since midnight; `24:00:00` is
/// allowed, as Postgres allows it. Fractions round to microseconds.
fn parse_time(time: &str, s: &str, kind: TypeKind) -> Result<i64> {
    let bad = || bad_format(kind, s);
    let (hms, frac) = match time.find('.') {
        Some(i) => (&time[..i], Some(&time[i + 1..])),
        None => (time, None),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    if !(2..=3).contains(&parts.len()) || (frac.is_some() && parts.len() != 3) {
        return Err(bad());
    }
    let h = number(parts[0], 1..=2).ok_or_else(bad)?;
    let mi = number(parts[1], 1..=2).ok_or_else(bad)?;
    let sec = parts
        .get(2)
        .map_or(Some(0), |p| number(p, 1..=2))
        .ok_or_else(bad)?;
    let mut us = 0i64;
    if let Some(f) = frac {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        // Round to six digits, half up as `rint` on positive values.
        let mut digits: Vec<u8> = f.bytes().map(|b| b - b'0').collect();
        digits.resize(digits.len().max(7), 0);
        us = digits[..6].iter().fold(0i64, |a, &d| a * 10 + i64::from(d));
        if digits[6] >= 5 {
            us += 1;
        }
    }
    // 24:00:00 is allowed, as Postgres allows it.
    if mi > 59 || sec > 60 || h > 24 || (h == 24 && (mi, sec, us) != (0, 0, 0)) {
        return Err(field_overflow(s));
    }
    Ok(((h * 60 + mi) * 60 + sec) * 1_000_000 + us)
}

/// `date_in` for ISO input: `YYYY-MM-DD [time] [BC]`, `infinity`, `-infinity`,
/// `epoch`, and `MM-DD-YY` as the default `DateStyle` reads it. Other
/// forms (month names, `YYYYMMDD`) are not read yet (`22007`).
pub fn parse_date(s: &str) -> Result<i32> {
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    match t.to_ascii_lowercase().as_str() {
        "infinity" | "+infinity" => return Ok(DATE_INFINITY),
        "-infinity" => return Ok(DATE_NEG_INFINITY),
        "epoch" => return Ok(-10_957),
        _ => {}
    }
    let (body, bc) = era(t);
    // A time after the date is checked and dropped, as `date_in` does.
    let (date, time) = match body.find(['T', 't', ' ']) {
        Some(i) => (&body[..i], Some(body[i + 1..].trim_start())),
        None => (body, None),
    };
    if let Some(time) = time {
        parse_time(time, s, TypeKind::Date)?;
    }
    let days = parse_ymd(date, bc, s)?.ok_or_else(|| bad_format(TypeKind::Date, s))?;
    if !(MIN_JD..DATE_END_JD).contains(&(days + EPOCH_JD)) {
        return Err(ExecError::new(
            SqlState::DatetimeFieldOverflow,
            format!("date out of range: \"{s}\""),
        ));
    }
    Ok(days as i32)
}

/// `timestamp_in` for ISO input: a date, then optionally `T` or a space
/// and `HH:MM[:SS[.frac]]`, then optionally ` BC`; `infinity`,
/// `-infinity`, `epoch`. Fractions round to microseconds.
pub fn parse_timestamp(s: &str) -> Result<i64> {
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    match t.to_ascii_lowercase().as_str() {
        "infinity" | "+infinity" => return Ok(TS_INFINITY),
        "-infinity" => return Ok(TS_NEG_INFINITY),
        "epoch" => return Ok(-10_957 * USECS_PER_DAY),
        _ => {}
    }
    let bad = || bad_format(TypeKind::Timestamp, s);
    let (body, bc) = era(t);
    let (date, time) = match body.find(['T', 't', ' ']) {
        Some(i) => (&body[..i], Some(body[i + 1..].trim_start())),
        None => (body, None),
    };
    let days = parse_ymd(date, bc, s)?.ok_or_else(bad)?;
    let tod = match time {
        Some(time) => parse_time(time, s, TypeKind::Timestamp)?,
        None => 0,
    };
    let jd = days + EPOCH_JD;
    if !(MIN_JD..TIMESTAMP_END_JD).contains(&jd) {
        return Err(ExecError::new(
            SqlState::DatetimeFieldOverflow,
            format!("timestamp out of range: \"{s}\""),
        ));
    }
    Ok(days * USECS_PER_DAY + tod)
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
