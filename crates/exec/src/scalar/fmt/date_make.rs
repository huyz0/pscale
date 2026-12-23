//! The time that the fields read by a template make (`do_to_timestamp`).

use super::date_in::{Found, Place, read};
use super::date_keys::{Calendar, DateTemplate};
use super::iso;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::Style;
use crate::scalar::datetime::{self, parse_error, round_timestamp};
use crate::scalar::dt_fields::{Tm, days_in, j2date, validate_date};
use crate::scalar::dt_parse::DtErr;
use crate::scalar::dt_tables::{DATE_M, Kind};
use crate::scalar::dt_zone::{abbreviation_west, zone_west};

const YEAR: u32 = 1 << (Kind::Year as u32);
const MONTH: u32 = 1 << (Kind::Month as u32);
const DAY: u32 = 1 << (Kind::Day as u32);

/// `to_timestamp(text, text)`.
pub(crate) fn timestamptz(text: &[u8], template: &DateTemplate, style: &Style) -> Result<i64> {
    let found = read(template, text)?;
    let tm = fields(&found, text)?;
    let west = west(&found, &tm, text)?.unwrap_or_else(|| zone_west(&tm, &style.zone));
    let t = datetime::micros_of(&tm, west)
        .ok_or_else(|| ExecError::new(SqlState::DatetimeFieldOverflow, "timestamp out of range"))?;
    match found.precision {
        0 => Ok(t),
        digits => round_timestamp(t, digits.into()),
    }
}

/// `to_date`.
pub(crate) fn date(text: &[u8], template: &DateTemplate) -> Result<i32> {
    let found = read(template, text)?;
    let tm = fields(&found, text)?;
    // A zone changes nothing, but must be one.
    west(&found, &tm, text)?;
    datetime::days_of(tm.year, tm.mon, tm.mday)
        .and_then(|d| datetime::valid_date(d.into()))
        .ok_or_else(|| datetime::out_of_range("date", text))
}

fn overflow(text: &[u8]) -> ExecError {
    parse_error(DtErr::FieldOverflow, None, "timestamp", text)
}

/// The fields of a clock and a calendar, each in its range.
pub(super) fn fields(f: &Found, text: &[u8]) -> Result<Tm> {
    let mut tm = Tm {
        mon: 1,
        mday: 1,
        ..Tm::default()
    };
    time(f, &mut tm)?;
    let mask = day(f, &mut tm)?;
    tm.fsec = f.millis.wrapping_mul(1000).wrapping_add(f.micros);
    if mask != 0 && validate_date(mask, true, false, false, &mut tm).is_err() {
        return Err(overflow(text));
    }
    let clock = (0..24).contains(&tm.hour)
        && (0..60).contains(&tm.min)
        && (0..60).contains(&tm.sec)
        && (0..1_000_000).contains(&tm.fsec);
    if clock { Ok(tm) } else { Err(overflow(text)) }
}

fn time(f: &Found, tm: &mut Tm) -> Result<()> {
    if f.second_of_day != 0 {
        tm.hour = f.second_of_day / 3600;
        tm.min = f.second_of_day % 3600 / 60;
        tm.sec = f.second_of_day % 60;
    }
    let given = |to: &mut i32, v: i32| {
        if v != 0 {
            *to = v;
        }
    };
    given(&mut tm.sec, f.sec);
    given(&mut tm.min, f.min);
    given(&mut tm.hour, f.hour);
    if !f.twelve {
        return Ok(());
    }
    if !(1..=12).contains(&tm.hour) {
        return Err(ExecError::new(
            SqlState::InvalidDatetimeFormat,
            format!("hour \"{}\" is invalid for the 12-hour clock", tm.hour),
        )
        .with_hint("Use the 24-hour clock, or give an hour between 1 and 12."));
    }
    tm.hour = tm.hour % 12 + if f.pm != 0 { 12 } else { 0 };
    Ok(())
}

/// The year, 0 being 1 BC, by the century too if the template asks for no
/// more than two digits; `None` if there is neither.
fn year(f: &Found) -> Option<i32> {
    let bc = f.bc != 0;
    let century = if bc {
        f.century.wrapping_neg()
    } else {
        f.century
    };
    // The century's year before its first.
    let before = |c: i32| c.wrapping_sub(1).wrapping_mul(100);
    if f.year == 0 {
        // Its first year.
        return match century {
            0 => None,
            1.. => Some(before(century).wrapping_add(1)),
            _ => Some(century.wrapping_mul(100).wrapping_add(1)),
        };
    }
    if century == 0 || f.year_digits > 2 {
        let year = if bc { f.year.wrapping_neg() } else { f.year };
        return Some(if year < 0 { year + 1 } else { year });
    }
    // Two digits are of the century that ends in `00`.
    Some(match (f.year % 100, century > 0) {
        (0, true) => century.wrapping_mul(100),
        (0, false) => century.wrapping_mul(100).wrapping_add(1),
        (y, true) => before(century).wrapping_add(y),
        (y, false) => century
            .wrapping_add(1)
            .wrapping_mul(100)
            .wrapping_sub(y)
            .wrapping_add(1),
    })
}

/// Fills in the date; which of its fields were given.
fn day(f: &Found, tm: &mut Tm) -> Result<u32> {
    let mut mask = 0;
    if let Some(y) = year(f) {
        tm.year = y;
        mask |= YEAR;
    }
    if f.julian != 0 {
        (tm.year, tm.mon, tm.mday) = j2date(f.julian);
        mask |= DATE_M;
    }
    let iso = f.calendar == Some(Calendar::IsoWeek);
    // The first day of a week.
    let first = |week: i32| week.wrapping_sub(1).wrapping_mul(7).wrapping_add(1);
    let mut day_of_year = f.day_of_year;
    if f.week != 0 {
        if iso {
            let weekday = (f.weekday != 0).then_some(f.weekday);
            (tm.year, tm.mon, tm.mday) = iso::date(tm.year, f.week, weekday);
            mask |= DATE_M;
        } else {
            day_of_year = first(f.week);
        }
    }
    let mday = match f.week_of_month {
        0 => f.day,
        week => first(week),
    };
    if mday != 0 {
        tm.mday = mday;
        mask |= DAY;
    }
    if f.month != 0 {
        tm.mon = f.month;
        mask |= MONTH;
    }
    if day_of_year == 0 || (tm.mon > 1 && tm.mday > 1) {
        return Ok(mask);
    }
    if tm.year == 0 && f.bc == 0 {
        return Err(ExecError::new(
            SqlState::InvalidDatetimeFormat,
            "cannot calculate day of year without year information",
        ));
    }
    if iso {
        let start = iso::week_start(tm.year, 1);
        (tm.year, tm.mon, tm.mday) = j2date(start.wrapping_sub(1).wrapping_add(day_of_year));
        return Ok(mask | DATE_M);
    }
    // The month that the day falls in; past the year, a thirteenth.
    let (mut month, mut left) = (1, day_of_year);
    while month <= 12 && left > days_in(tm.year, month) {
        left -= days_in(tm.year, month);
        month += 1;
    }
    if tm.mon <= 1 {
        tm.mon = month;
    }
    if tm.mday <= 1 {
        tm.mday = left;
    }
    Ok(mask | MONTH | DAY)
}

/// Seconds west of UTC, if the text says.
pub(super) fn west(f: &Found, tm: &Tm, text: &[u8]) -> Result<Option<i32>> {
    if f.zone_sign != 0 {
        // `MAX_TZDISP_HOUR`.
        if !(0..=15).contains(&f.zone_hour) || !(0..60).contains(&f.zone_min) {
            return Err(parse_error(DtErr::TzDispOverflow, None, "timestamp", text));
        }
        return Ok(Some(-f.zone_sign * (f.zone_hour * 60 + f.zone_min) * 60));
    }
    Ok(match &f.place {
        None => None,
        Some(Place::East(east)) => Some(-east),
        Some(Place::Dynamic(zone, name)) => Some(abbreviation_west(tm, name, zone)),
    })
}
