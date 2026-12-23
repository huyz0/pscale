//! Times as SQL/JSON reads and compares them: by a template of the SQL
//! standard, or one of the ISO 8601 forms (`parse_datetime`,
//! `executeDateTimeMethod`, `compareDatetime`).

use std::cmp::Ordering;
use std::sync::LazyLock;

use super::date_in::read;
use super::date_keys::DateTemplate;
use super::date_make::{fields, west};
use super::is_space;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::Style;
use crate::scalar::datetime::{
    self, USECS_PER_DAY, civil_from_days, digits, iso_clock, iso_date, iso_timestamp,
    round_timestamp,
};
use crate::scalar::text::push_int;
use crate::scalar::time::{round_time, time_to_timetz};
use crate::scalar::timestamptz as tstz;
use crate::types::TimeTz;

/// Which type a [`Moment`] is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MomentKind {
    Date,
    Time,
    TimeTz,
    Timestamp,
    TimestampTz,
}

use MomentKind::{Date, Time, TimeTz as ZonedTime, Timestamp, TimestampTz};

impl MomentKind {
    /// Its name in the messages of conversions.
    fn short(self) -> &'static str {
        match self {
            Date => "date",
            Time => "time",
            ZonedTime => "timetz",
            Timestamp => "timestamp",
            TimestampTz => "timestamptz",
        }
    }

    /// Its name as `format_type` has it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Date => "date",
            Time => "time without time zone",
            ZonedTime => "time with time zone",
            Timestamp => "timestamp without time zone",
            TimestampTz => "timestamp with time zone",
        }
    }
}

/// A date or time of one of the five types, never infinite.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moment {
    pub(crate) kind: MomentKind,
    /// Seconds west of UTC of what has a zone: a `timestamptz` keeps the
    /// one it was written in.
    west: i32,
    /// Days of a date, microseconds of the others.
    value: i64,
}

/// The session, for conversions that need its time zone, and whether they
/// may use it.
#[derive(Clone, Copy)]
pub(crate) struct Session<'a> {
    pub(crate) style: &'a Style,
    pub(crate) now: Option<i64>,
    pub(crate) zoned: bool,
}

impl Session<'_> {
    /// `checkTimezoneIsUsedForCast`
    fn may(&self, from: MomentKind, to: MomentKind) -> Result<()> {
        if self.zoned {
            return Ok(());
        }
        let (from, to) = (from.short(), to.short());
        Err(ExecError::new(
            SqlState::FeatureNotSupported,
            format!("cannot convert value from {from} to {to} without time zone usage"),
        )
        .with_hint("Use *_tz() function for time zone support."))
    }
}

/// The ISO forms, each with whether it starts with a date and what divides
/// that from a time.
static FORMS: LazyLock<Vec<(bool, Option<u8>, DateTemplate)>> = LazyLock::new(|| {
    let forms = [
        (true, None, "yyyy-mm-dd"),
        (false, None, "HH24:MI:SS.USTZ"),
        (false, None, "HH24:MI:SSTZ"),
        (false, None, "HH24:MI:SS.US"),
        (false, None, "HH24:MI:SS"),
        (true, Some(b' '), "yyyy-mm-dd HH24:MI:SS.USTZ"),
        (true, Some(b' '), "yyyy-mm-dd HH24:MI:SSTZ"),
        (true, Some(b'T'), "yyyy-mm-dd\"T\"HH24:MI:SS.USTZ"),
        (true, Some(b'T'), "yyyy-mm-dd\"T\"HH24:MI:SSTZ"),
        (true, Some(b' '), "yyyy-mm-dd HH24:MI:SS.US"),
        (true, Some(b' '), "yyyy-mm-dd HH24:MI:SS"),
        (true, Some(b'T'), "yyyy-mm-dd\"T\"HH24:MI:SS.US"),
        (true, Some(b'T'), "yyyy-mm-dd\"T\"HH24:MI:SS"),
    ];
    let read = |text| DateTemplate::standard(text).expect("a template of the standard");
    (forms.into_iter())
        .map(|(dated, divider, text)| (dated, divider, read(text)))
        .collect()
});

#[cold]
fn bad(message: &str) -> ExecError {
    ExecError::new(SqlState::InvalidDatetimeFormat, message)
}

/// `Z` or `+hh[:mm]` at the end of an ISO form, as seconds west of UTC.
fn iso_zone(s: &[u8]) -> Option<i32> {
    let (sign, hours, minutes) = match s {
        b"Z" => return Some(0),
        [sign, _, _] => (sign, digits(s, 1, 2)?, 0),
        [sign, _, _, b':', _, _] => (sign, digits(s, 1, 2)?, digits(s, 4, 2)?),
        _ => return None,
    };
    let secs = (hours * 60 + minutes) * 60;
    match sign {
        _ if hours > 15 || minutes > 59 => None,
        b'+' => Some(-secs),
        b'-' => Some(secs),
        _ => None,
    }
}

impl Moment {
    fn new(kind: MomentKind, value: i64) -> Moment {
        Moment {
            kind,
            west: 0,
            value,
        }
    }

    fn zoned(kind: MomentKind, value: i64, west: i32) -> Moment {
        Moment { kind, west, value }
    }

    /// The time that `text` is by a [standard](DateTemplate::standard)
    /// template.
    pub(crate) fn by(template: &DateTemplate, text: &[u8]) -> Result<Moment> {
        let found = read(template, text)?;
        let tm = fields(&found, text)?;
        let west = west(&found, &tm, text)?.unwrap_or(0);
        let out_of_range = |kind: MomentKind| {
            let message = format!("{} out of range", kind.short());
            ExecError::new(SqlState::DatetimeFieldOverflow, message)
        };
        let precision = match found.precision {
            0 => 6,
            digits => digits.into(),
        };
        let day = || (i64::from(tm.hour) * 60 + i64::from(tm.min)) * 60 + i64::from(tm.sec);
        let time = || round_time(day() * 1_000_000 + i64::from(tm.fsec), precision);
        Ok(match template.has() {
            (true, true, true) => {
                let t = datetime::micros_of(&tm, west).ok_or_else(|| out_of_range(TimestampTz))?;
                Moment::zoned(TimestampTz, round_timestamp(t, precision)?, west)
            }
            (true, true, false) => {
                let t = datetime::micros_of(&tm, 0).ok_or_else(|| out_of_range(Timestamp))?;
                Moment::new(Timestamp, round_timestamp(t, precision)?)
            }
            (true, false, true) => return Err(bad("datetime format is zoned but not timed")),
            (true, false, false) => {
                let days = datetime::days_of(tm.year, tm.mon, tm.mday)
                    .and_then(|d| datetime::valid_date(d.into()))
                    .ok_or_else(|| datetime::out_of_range("date", text))?;
                Moment::new(Date, days.into())
            }
            (false, true, true) => Moment::zoned(ZonedTime, time(), west),
            (false, true, false) => Moment::new(Time, time()),
            (false, false, _) => {
                return Err(bad("datetime format is not dated and not timed"));
            }
        })
    }

    /// The time that `text` is in the first of the ISO forms that fits.
    #[inline]
    pub(crate) fn iso(text: &[u8]) -> Option<Moment> {
        Moment::plain(text).or_else(|| Moment::odd(text))
    }

    /// The same if each field has all its digits, as most have.
    #[inline]
    fn plain(text: &[u8]) -> Option<Moment> {
        if text.len() == 10 && text[4] == b'-' {
            let (y, m, d) = iso_date(text)?;
            return Some(Moment::new(Date, datetime::days_of(y, m, d)?.into()));
        }
        let (kinds, t, rest) = match iso_timestamp(text) {
            Some((t, rest)) => ((Timestamp, TimestampTz), t, rest),
            None => {
                let (t, rest) = iso_clock(text)?;
                ((Time, ZonedTime), t, rest)
            }
        };
        if rest.is_empty() {
            return Some(Moment::new(kinds.0, t));
        }
        let west = iso_zone(rest)?;
        let t = match kinds.1 {
            TimestampTz => t + i64::from(west) * 1_000_000,
            _ => t,
        };
        Some(Moment::zoned(kinds.1, t, west))
    }

    #[inline(never)]
    fn odd(text: &[u8]) -> Option<Moment> {
        // What ends the first number tells dates from times.
        let blank = |b: &&u8| is_space(**b);
        let number = &text[text.iter().take_while(blank).count()..];
        let number = number.strip_prefix(b"-").unwrap_or(number);
        let number = number.strip_prefix(b"+").unwrap_or(number);
        let end = number.iter().find(|b| !b.is_ascii_digit())?;
        let dated = match end {
            b'-' => true,
            b':' => false,
            _ => return None,
        };
        FORMS
            .iter()
            .filter(|(d, divider, _)| *d == dated && divider.is_none_or(|b| text.contains(&b)))
            .find_map(|(_, _, form)| Moment::by(form, text).ok())
    }

    /// The same as another type; `None` where that has nothing of it.
    pub(crate) fn to(self, kind: MomentKind, by: Session<'_>) -> Result<Option<Moment>> {
        let (t, zone) = (self.value, &by.style.zone);
        // Dates are of 32 bits.
        let days = t as i32;
        let local = |local: i64, utc: i64| {
            let west = (utc - local) / 1_000_000;
            Moment::zoned(TimestampTz, utc, west as i32)
        };
        let of_day = |t: i64| t.rem_euclid(USECS_PER_DAY);
        Ok(Some(match (self.kind, kind) {
            (from, to) if from == to => self,
            (Timestamp, Date) => Moment::new(Date, t.div_euclid(USECS_PER_DAY)),
            (TimestampTz, Date) => {
                by.may(TimestampTz, Date)?;
                Moment::new(Date, tstz::to_date(t, zone).into())
            }
            (ZonedTime, Time) => {
                by.may(ZonedTime, Time)?;
                Moment::new(Time, t)
            }
            (Timestamp, Time) => Moment::new(Time, of_day(t)),
            (TimestampTz, Time) => {
                by.may(TimestampTz, Time)?;
                return Ok(tstz::time_of(t, zone).map(|(t, _)| Moment::new(Time, t)));
            }
            (Time, ZonedTime) => {
                by.may(Time, ZonedTime)?;
                let t = time_to_timetz(t, by.style.clock(by.now))?;
                Moment::zoned(ZonedTime, t.micros, t.zone)
            }
            // This reads the session's zone without asking.
            (TimestampTz, ZonedTime) => {
                let time = tstz::time_of(t, zone);
                return Ok(time.map(|(t, west)| Moment::zoned(ZonedTime, t, west)));
            }
            (Date, Timestamp) => Moment::new(Timestamp, datetime::date_to_timestamp(days)?),
            (TimestampTz, Timestamp) => {
                by.may(TimestampTz, Timestamp)?;
                Moment::new(Timestamp, tstz::to_timestamp(t, zone)?)
            }
            (Date, TimestampTz) => {
                by.may(Date, TimestampTz)?;
                local(
                    datetime::date_to_timestamp(days)?,
                    tstz::from_date(days, zone)?,
                )
            }
            (Timestamp, TimestampTz) => {
                by.may(Timestamp, TimestampTz)?;
                local(t, tstz::from_timestamp(t, zone)?)
            }
            _ => return Ok(None),
        }))
    }

    /// The same with so many digits of a second.
    pub(crate) fn rounded(self, precision: i32) -> Result<Moment> {
        let precision = precision.min(6);
        let value = match self.kind {
            Date => self.value,
            Time | ZonedTime => round_time(self.value, precision),
            Timestamp | TimestampTz => round_timestamp(self.value, precision)?,
        };
        Ok(Moment { value, ..self })
    }

    /// How it compares with another; `None` for a date with a time of day.
    pub(crate) fn compare(self, other: Moment, by: Session<'_>) -> Result<Option<Ordering>> {
        let key = |m: Moment| {
            let (micros, zone) = (m.value, m.west);
            TimeTz { micros, zone }.key()
        };
        let zone = &by.style.zone;
        // Days may be more microseconds than a timestamp has bits.
        let micros = |days: i64| i128::from(days) * i128::from(USECS_PER_DAY);
        Ok(Some(match (self.kind, other.kind) {
            (ZonedTime, ZonedTime) => key(self).cmp(&key(other)),
            (a, b) if a == b => self.value.cmp(&other.value),
            (Date, Timestamp) => micros(self.value).cmp(&other.value.into()),
            (Date, TimestampTz) => {
                by.may(Date, TimestampTz)?;
                match i64::try_from(micros(self.value)) {
                    Ok(local) => tstz::comparable(local, zone).cmp(&other.value),
                    // No date is that far back.
                    Err(_) => Ordering::Greater,
                }
            }
            (Timestamp, TimestampTz) => {
                by.may(Timestamp, TimestampTz)?;
                tstz::comparable(self.value, zone).cmp(&other.value)
            }
            (Time, ZonedTime) => {
                by.may(Time, ZonedTime)?;
                time_to_timetz(self.value, by.style.clock(by.now))?
                    .key()
                    .cmp(&key(other))
            }
            (Timestamp | TimestampTz, Date) | (TimestampTz, Timestamp) | (ZonedTime, Time) => {
                return Ok(other.compare(self, by)?.map(Ordering::reverse));
            }
            _ => return Ok(None),
        }))
    }

    /// The most bytes that [`Moment::print`] appends.
    pub(crate) const WIDEST: usize = 48;

    /// Appends it as JSON writes it, by ISO 8601 (`JsonEncodeDateTime`).
    pub(crate) fn print(self, out: &mut Vec<u8>) {
        let two = |out: &mut Vec<u8>, v: u32| {
            out.extend([b'0' + (v / 10 % 10) as u8, b'0' + (v % 10) as u8]);
        };
        let local = match self.kind {
            TimestampTz => self.value - i64::from(self.west) * 1_000_000,
            _ => self.value,
        };
        let (days, time) = match self.kind {
            Date => (Some(local), None),
            Time | ZonedTime => (None, Some(local)),
            Timestamp | TimestampTz => (
                Some(local.div_euclid(USECS_PER_DAY)),
                Some(local.rem_euclid(USECS_PER_DAY)),
            ),
        };
        let mut before_christ = false;
        if let Some(days) = days {
            let (year, month, day) = civil_from_days(days);
            before_christ = year <= 0;
            // There is no year 0: it is 1 BC.
            let year = if before_christ { 1 - year } else { year } as u32;
            match year / 100 {
                high @ ..100 => two(out, high),
                high => push_int(out, high.into()),
            }
            two(out, year % 100);
            for v in [month, day] {
                out.push(b'-');
                two(out, v);
            }
        }
        if let Some(time) = time {
            if days.is_some() {
                out.push(b'T');
            }
            let (secs, micros) = ((time / 1_000_000) as u32, (time % 1_000_000) as u32);
            two(out, secs / 3600);
            out.push(b':');
            two(out, secs / 60 % 60);
            out.push(b':');
            two(out, secs % 60);
            if micros != 0 {
                out.push(b'.');
                for v in [micros / 10_000, micros / 100, micros] {
                    two(out, v % 100);
                }
                while out.last() == Some(&b'0') {
                    out.pop();
                }
            }
        }
        if matches!(self.kind, ZonedTime | TimestampTz) {
            let secs = self.west.unsigned_abs();
            out.push(if self.west > 0 { b'-' } else { b'+' });
            two(out, secs / 3600);
            out.push(b':');
            two(out, secs / 60 % 60);
            if !secs.is_multiple_of(60) {
                out.push(b':');
                two(out, secs % 60);
            }
        }
        if before_christ {
            out.extend(b" BC");
        }
    }
}
