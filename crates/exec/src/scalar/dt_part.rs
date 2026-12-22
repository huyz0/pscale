//! `extract` and `date_part`: one field of a date, a time or an interval,
//! as `numeric` or as `double precision` (`timestamp_part_common` and its
//! kin in Postgres's `timestamp.c` and `date.c`).

use super::datetime::{
    DATE_INFINITY, DATE_NEG_INFINITY, EPOCH_JD, EPOCH_US, TS_NEG_INFINITY, USECS_PER_DAY,
    civil_from_days, is_finite,
};
use super::dt_units::{Named, Unit};
use super::dt_zone::unix_seconds;
use super::numeric;
use super::tz::Zone;
use crate::error::Result;
use crate::types::{Interval, Numeric, TimeTz};

const SECOND: i64 = 1_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const SECS_PER_DAY: i64 = 86_400;

/// What a field is returned as.
pub(crate) trait Part: Sized {
    fn whole(v: i64) -> Self;
    /// Microseconds, as seconds or as milliseconds: the seconds of a
    /// minute.
    fn seconds(micros: i64) -> Self;
    fn millis(micros: i64) -> Self;
    /// Seconds between two times, both in microseconds.
    fn since(t: i64, epoch: i64) -> Result<Self>;
    /// Seconds of microseconds and whole seconds.
    fn epoch(micros: i64, secs: i64) -> Self;
    fn span(v: Interval) -> Self;
    /// A Julian day and the microseconds of that day.
    fn julian(day: i64, micros: i64) -> Result<Self>;
    fn infinity(negative: bool) -> Self;
}

fn number(mantissa: i128, scale: u16) -> Numeric {
    Numeric { mantissa, scale }
}

impl Part for Numeric {
    #[inline]
    fn whole(v: i64) -> Numeric {
        number(v.into(), 0)
    }
    #[inline]
    fn seconds(micros: i64) -> Numeric {
        number(micros.into(), 6)
    }
    #[inline]
    fn millis(micros: i64) -> Numeric {
        number(micros.into(), 3)
    }
    fn since(t: i64, epoch: i64) -> Result<Numeric> {
        if let Some(d) = t.checked_sub(epoch) {
            return Ok(number(d.into(), 6));
        }
        // Then Postgres divides, to fewer digits.
        let d = number(i128::from(t) - i128::from(epoch), 0);
        numeric::rescale(numeric::div(d, Numeric::whole(SECOND))?, 6)
    }
    fn epoch(micros: i64, secs: i64) -> Numeric {
        number(i128::from(micros) + i128::from(secs) * 1_000_000, 6)
    }
    fn span(v: Interval) -> Numeric {
        // A year is 365.25 days: in quarters of a day, all is whole.
        let (years, months) = (i64::from(v.months / 12), i64::from(v.months % 12));
        let quarters = 1_461 * years + 120 * months + 4 * i64::from(v.days);
        Numeric::epoch(v.micros, quarters * (SECS_PER_DAY / 4))
    }
    fn julian(day: i64, micros: i64) -> Result<Numeric> {
        let part = numeric::div(Numeric::whole(micros), Numeric::whole(USECS_PER_DAY))?;
        numeric::add(Numeric::whole(day), part)
    }
    fn infinity(negative: bool) -> Numeric {
        if negative {
            Numeric::NEG_INFINITY
        } else {
            Numeric::INFINITY
        }
    }
}

impl Part for f64 {
    #[inline]
    fn whole(v: i64) -> f64 {
        v as f64
    }
    #[inline]
    fn seconds(micros: i64) -> f64 {
        (micros / SECOND) as f64 + (micros % SECOND) as f64 / 1e6
    }
    #[inline]
    fn millis(micros: i64) -> f64 {
        (micros / SECOND) as f64 * 1e3 + (micros % SECOND) as f64 / 1e3
    }
    fn since(t: i64, epoch: i64) -> Result<f64> {
        Ok(match t.checked_sub(epoch) {
            Some(d) => d as f64 / 1e6,
            None => (t as f64 - epoch as f64) / 1e6,
        })
    }
    fn epoch(micros: i64, secs: i64) -> f64 {
        micros as f64 / 1e6 + secs as f64
    }
    fn span(v: Interval) -> f64 {
        let day = SECS_PER_DAY as f64;
        let mut secs = v.micros as f64 / 1e6;
        secs += 365.25 * day * f64::from(v.months / 12);
        secs += 30.0 * day * f64::from(v.months % 12);
        secs + day * f64::from(v.days)
    }
    fn julian(day: i64, micros: i64) -> Result<f64> {
        let secs = (micros / SECOND) as f64 + (micros % SECOND) as f64 / 1e6;
        Ok(day as f64 + secs / SECS_PER_DAY as f64)
    }
    fn infinity(negative: bool) -> f64 {
        if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }
    }
}

/// The years up to `year` (0 is 1 BC) in groups of `n`, counted from 1 up
/// and from -1 down.
fn group(year: i64, n: i64) -> i64 {
    if year > 0 {
        (year + n - 1) / n
    } else {
        -((n - 1 - (year - 1)) / n)
    }
}

/// A year with none before 1 but 1 BC, which is -1.
fn without_zero(year: i64) -> i64 {
    if year > 0 { year } else { year - 1 }
}

/// Days since 2000-01-01, a Saturday, as the day of the week from Sunday.
fn weekday(days: i64) -> i64 {
    (days + 6).rem_euclid(7)
}

/// The Thursday of a day's ISO week, whose year the week belongs to.
fn thursday(days: i64) -> i64 {
    days - (weekday(days) + 6) % 7 + 3
}

/// The day of the year of a day, from 0.
fn year_day(days: i64) -> i64 {
    let (year, month, day) = civil_from_days(days);
    let before = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    before[month as usize - 1] + i64::from(day) - 1 + i64::from(leap && month > 2)
}

/// The Monday of a day's ISO week.
pub(super) fn monday(days: i64) -> i64 {
    thursday(days) - 3
}

/// A field that a date decides; `None` of another.
#[inline]
fn of_date(unit: Unit, days: i64) -> Option<i64> {
    let (year, month, day) = civil_from_days(days);
    Some(match unit {
        Unit::Day => day.into(),
        Unit::Month => month.into(),
        Unit::Quarter => (i64::from(month) - 1) / 3 + 1,
        Unit::Year => without_zero(year),
        Unit::Decade => year.div_euclid(10),
        Unit::Century => group(year, 100),
        Unit::Millennium => group(year, 1_000),
        Unit::Week => year_day(thursday(days)) / 7 + 1,
        Unit::IsoYear => without_zero(civil_from_days(thursday(days)).0),
        Unit::Dow => weekday(days),
        Unit::IsoDow => (weekday(days) + 6) % 7 + 1,
        Unit::Doy => year_day(days) + 1,
        _ => return None,
    })
}

/// A field that a time of day decides, or a span of hours, whose every
/// field has its sign; `None` of another.
#[inline]
fn of_time<P: Part>(unit: Unit, micros: i64) -> Option<P> {
    Some(match unit {
        Unit::Microsecond => P::whole(micros % MINUTE),
        Unit::Millisecond => P::millis(micros % MINUTE),
        Unit::Second => P::seconds(micros % MINUTE),
        Unit::Minute => P::whole(micros / MINUTE % 60),
        Unit::Hour => P::whole(micros / HOUR),
        _ => return None,
    })
}

/// A field of an offset of so many seconds east of UTC.
fn of_zone(unit: Unit, east: i32) -> Option<i64> {
    let east = i64::from(east);
    Some(match unit {
        Unit::Zone => east,
        Unit::ZoneHour => east / 3_600,
        Unit::ZoneMinute => east / 60 % 60,
        _ => return None,
    })
}

/// Whether a field grows without end as time goes on: it is infinite of
/// an infinity, where the others are null.
fn grows(unit: Unit) -> bool {
    use Unit::{Century, Decade, Epoch, IsoYear, Julian, Millennium, Year};
    matches!(
        unit,
        Year | Decade | Century | Millennium | Julian | IsoYear | Epoch
    )
}

/// `extract_date`.
#[inline]
pub(crate) fn date(name: Named<'_>, d: i32) -> Result<Option<Numeric>> {
    const TYPE: &str = "date";
    let (unit, days) = (name.unit(TYPE)?, i64::from(d));
    let v = match unit {
        Unit::Julian => Some(days + EPOCH_JD),
        Unit::Epoch => Some((days + 10_957) * SECS_PER_DAY),
        _ => of_date(unit, days),
    };
    let v = v.ok_or_else(|| name.unsupported(TYPE))?;
    if d == DATE_INFINITY || d == DATE_NEG_INFINITY {
        return Ok(grows(unit).then(|| Numeric::infinity(d == DATE_NEG_INFINITY)));
    }
    Ok(Some(Numeric::whole(v)))
}

/// `timestamp_part_common`, and with a zone `timestamptz_part_common`.
#[inline]
pub(crate) fn timestamp<P: Part>(
    name: Named<'_>,
    t: i64,
    zone: Option<&Zone>,
) -> Result<Option<P>> {
    let ty = match zone {
        Some(_) => "timestamp with time zone",
        None => "timestamp without time zone",
    };
    let unit = name.unit(ty)?;
    if !is_finite(t) {
        return Ok(grows(unit).then(|| P::infinity(t == TS_NEG_INFINITY)));
    }
    if unit == Unit::Epoch {
        return P::since(t, EPOCH_US).map(Some);
    }
    let east = zone.map_or(0, |z| z.offset_at(unix_seconds(t)));
    let local = t + i64::from(east) * SECOND;
    let (days, time) = (
        local.div_euclid(USECS_PER_DAY),
        local.rem_euclid(USECS_PER_DAY),
    );
    if unit == Unit::Julian {
        return P::julian(days + EPOCH_JD, time).map(Some);
    }
    let v = of_time(unit, time).or_else(|| of_date(unit, days).map(P::whole));
    let of_zone = || {
        zone.and_then(|_| of_zone(unit, east))
            .map(P::whole)
            .ok_or_else(|| name.unsupported(ty))
    };
    v.map_or_else(of_zone, Ok).map(Some)
}

/// `time_part_common`.
#[inline]
pub(crate) fn time<P: Part>(name: Named<'_>, t: i64) -> Result<P> {
    const TYPE: &str = "time without time zone";
    match name.known(TYPE)? {
        Unit::Epoch => Ok(P::epoch(t, 0)),
        unit => of_time(unit, t).ok_or_else(|| name.unsupported(TYPE)),
    }
}

/// `timetz_part_common`.
#[inline]
pub(crate) fn timetz<P: Part>(name: Named<'_>, t: TimeTz) -> Result<P> {
    const TYPE: &str = "time with time zone";
    let unit = name.known(TYPE)?;
    if unit == Unit::Epoch {
        return Ok(P::epoch(t.micros, t.zone.into()));
    }
    of_time(unit, t.micros)
        .or_else(|| of_zone(unit, t.zone.wrapping_neg()).map(P::whole))
        .ok_or_else(|| name.unsupported(TYPE))
}

/// `interval_part_common`.
#[inline]
pub(crate) fn interval<P: Part>(name: Named<'_>, v: Interval) -> Result<Option<P>> {
    const TYPE: &str = "interval";
    let unit = if v.is_finite() {
        name.known(TYPE)?
    } else {
        name.unit(TYPE)?
    };
    let (years, months) = (i64::from(v.months / 12), i64::from(v.months % 12));
    let part = match unit {
        Unit::Epoch => Some(P::span(v)),
        Unit::Day => Some(P::whole(v.days.into())),
        Unit::Month => Some(P::whole(months)),
        Unit::Quarter => Some(P::whole(months / 3 + 1)),
        Unit::Year => Some(P::whole(years)),
        Unit::Decade => Some(P::whole(years / 10)),
        Unit::Century => Some(P::whole(years / 100)),
        Unit::Millennium => Some(P::whole(years / 1_000)),
        _ => of_time(unit, v.micros),
    };
    let part = part.ok_or_else(|| name.unsupported(TYPE))?;
    if !v.is_finite() {
        // Days and hours too: neither starts anew in an interval.
        let all = grows(unit) || matches!(unit, Unit::Day | Unit::Hour);
        return Ok(all.then(|| P::infinity(v == Interval::NEG_INFINITY)));
    }
    Ok(Some(part))
}
