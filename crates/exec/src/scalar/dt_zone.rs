//! Which offset from UTC a decoded date and time was meant in: one written
//! out, a named zone's or an abbreviation's at that time, or the
//! session's.

use super::dt_decode::{EPOCH_JD, USECS_PER_DAY};
use super::dt_fields::{Tm, date2j, j2date};
use super::dt_parse::{DtErr, Fields};
use super::dt_tables::{Abbrev, Kind};
use super::tz::Zone;

/// Seconds from 1970 to 2000.
pub(super) const EPOCH_SECONDS: i64 = 10_957 * 86_400;

/// The session's time zone and the start of its transaction.
#[derive(Clone, Copy, Debug)]
pub struct Clock<'a> {
    /// `TimeZone`.
    pub zone: &'a Zone,
    /// Microseconds since 2000-01-01 UTC; `None` refuses `now`, `today`,
    /// `yesterday` and `tomorrow` in input with `0A000`.
    pub now: Option<i64>,
}

impl Clock<'_> {
    /// What clocks showed at the start of the transaction, microseconds
    /// since 2000-01-01, and the zone's seconds west of UTC then.
    pub(super) fn local(self) -> Result<(i64, i32), DtErr> {
        let now = self.now.ok_or(DtErr::NoClock)?;
        let offset = self.zone.offset_at(unix_seconds(now));
        Ok((now + i64::from(offset) * 1_000_000, -offset))
    }
}

/// The date of `now`, local microseconds since 2000-01-01, moved by
/// `shift` days.
pub(super) fn set_day(now: i64, shift: i32, tm: &mut Tm) {
    let jd = now.div_euclid(USECS_PER_DAY) as i32 + EPOCH_JD + shift;
    (tm.year, tm.mon, tm.mday) = j2date(jd);
}

/// `timestamptz_to_time_t`: whole seconds since 1970, rounded down.
#[inline]
pub(super) fn unix_seconds(us: i64) -> i64 {
    us.div_euclid(1_000_000) + EPOCH_SECONDS
}

/// The time zone of an input.
#[derive(Clone, Debug, Default)]
pub(super) struct Place {
    /// Whether it had one.
    pub given: bool,
    /// Seconds west of UTC, unless a zone below says.
    pub west: i32,
    /// A zone by its full name.
    pub named: Option<Zone>,
    /// An abbreviation that a zone gives its meaning, and its field.
    pub dynamic: Option<(Zone, usize)>,
    /// Whether a time without a date is meant to be today's.
    pub today: bool,
}

impl Place {
    /// Notes the abbreviation in field `i`; its token type and value.
    pub(super) fn abbreviated(&mut self, a: Abbrev, i: usize) -> (Kind, i32) {
        match a {
            Abbrev::Standard(east) => {
                self.west = -east;
                (Kind::Tz, east)
            }
            Abbrev::Daylight(east) => {
                self.west = -east;
                (Kind::Dtz, east)
            }
            Abbrev::Dynamic(zone) => {
                self.dynamic = Some((zone, i));
                (Kind::Dyntz, 0)
            }
        }
    }

    /// Seconds west of UTC when clocks there showed `tm`.
    pub(super) fn west(&self, tm: &Tm, f: &Fields, clock: Clock<'_>) -> Result<i32, DtErr> {
        let mut tm = *tm;
        if self.today {
            set_day(clock.local()?.0, 0, &mut tm);
        }
        Ok(match (&self.dynamic, &self.named) {
            (Some((zone, i)), _) => abbreviation_west(&tm, f.get(*i), zone),
            (None, Some(zone)) => zone_west(&tm, zone),
            (None, None) if self.given => self.west,
            (None, None) => zone_west(&tm, clock.zone),
        })
    }
}

/// `tm` in seconds since 1970, as if clocks ran on UTC; `None` outside
/// the dates that have a Julian day.
fn local_seconds(tm: &Tm) -> Option<i64> {
    super::datetime::valid_julian(tm.year, tm.mon).then(|| {
        let days = i64::from(date2j(tm.year, tm.mon, tm.mday) - EPOCH_JD);
        let time = (i64::from(tm.hour) * 60 + i64::from(tm.min)) * 60 + i64::from(tm.sec);
        days * 86_400 + time + EPOCH_SECONDS
    })
}

/// `DetermineTimeZoneOffset`: seconds west of UTC in `zone` when its
/// clocks showed `tm`.
pub(super) fn zone_west(tm: &Tm, zone: &Zone) -> i32 {
    local_seconds(tm).map_or(0, |t| -zone.of_local(t).offset)
}

/// `DetermineTimeZoneAbbrevOffset`: the same by one of the zone's
/// abbreviations.
pub(super) fn abbreviation_west(tm: &Tm, name: &[u8], zone: &Zone) -> i32 {
    let west = zone_west(tm, zone);
    let t = local_seconds(tm).map_or(0, |t| t + i64::from(west));
    zone.abbreviated(name, t).map_or(west, |l| -l.offset)
}
