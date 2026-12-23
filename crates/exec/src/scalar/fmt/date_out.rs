//! `to_char` of timestamps and intervals (`DCH_to_char`).

use super::date_keys::{DAYS, DateKey, DateTemplate, MONTHS, ROMAN};
use super::{Case, Marks, Part, iso, ordinal};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::datetime::{USECS_PER_DAY, civil_from_days};
use crate::scalar::dt_fields::date2j;
use crate::scalar::dt_zone::unix_seconds;
use crate::scalar::tz::Zone;
use crate::types::Interval;

/// The most bytes a part of a template becomes: a zone's abbreviation, a
/// number and its ending.
const WIDEST: usize = 32;

/// `TmToChar`: a time in the fields a template can name.
pub(crate) struct Moment<'a> {
    year: i32,
    month: i32,
    day: i32,
    hour: i64,
    min: i32,
    sec: i32,
    micros: i32,
    interval: bool,
    /// Seconds east of UTC.
    east: i32,
    zone: Option<&'a str>,
}

impl<'a> Moment<'a> {
    /// What clocks of `zone` show at `t`, which is finite.
    pub(crate) fn at(t: i64, zone: &'a Zone) -> Moment<'a> {
        let at = zone.at(unix_seconds(t));
        Moment {
            east: at.offset,
            zone: Some(at.abbreviation),
            ..Moment::local(t + i64::from(at.offset) * 1_000_000)
        }
    }

    pub(crate) fn local(local: i64) -> Moment<'a> {
        let (year, month, day) = civil_from_days(local.div_euclid(USECS_PER_DAY));
        let time = local.rem_euclid(USECS_PER_DAY);
        let secs = (time / 1_000_000) as i32;
        Moment {
            year: year as i32,
            month: month as i32,
            day: day as i32,
            hour: i64::from(secs / 3600),
            min: secs / 60 % 60,
            sec: secs % 60,
            micros: (time % 1_000_000) as i32,
            interval: false,
            east: 0,
            zone: None,
        }
    }

    pub(crate) fn interval(v: Interval) -> Moment<'static> {
        let secs = v.micros / 1_000_000;
        Moment {
            year: v.months / 12,
            month: v.months % 12,
            day: v.days,
            hour: secs / 3600,
            min: (secs / 60 % 60) as i32,
            sec: (secs % 60) as i32,
            micros: (v.micros % 1_000_000) as i32,
            interval: true,
            east: 0,
            zone: None,
        }
    }

    fn julian(&self) -> i32 {
        date2j(self.year, self.month, self.day)
    }

    /// The day of the year from 1; of an interval, about all its days.
    fn day_of_year(&self) -> i32 {
        if self.interval {
            let months = self.year.wrapping_mul(12).wrapping_add(self.month);
            return months.wrapping_mul(30).wrapping_add(self.day);
        }
        self.julian() - date2j(self.year, 1, 1) + 1
    }

    /// From Sunday, 0.
    fn weekday(&self) -> i32 {
        (self.julian() + 1).rem_euclid(7)
    }

    /// `ADJUST_YEAR`: no year 0 but in an interval.
    fn shown(&self, year: i32) -> i32 {
        if self.interval || year > 0 {
            year
        } else {
            1 - year
        }
    }

    fn iso_year(&self) -> i32 {
        iso::year(self.year, self.month, self.day)
    }

    fn century(&self) -> i32 {
        if self.interval {
            self.year / 100
        } else if self.year > 0 {
            (self.year - 1) / 100 + 1
        } else {
            self.year / 100 - 1
        }
    }
}

/// `v` with zeros before it to a width that a sign counts in.
fn push_padded(out: &mut Vec<u8>, v: i64, width: usize) {
    if let (4, 0..10_000) = (width, v) {
        let (high, low) = (TWO_DIGITS[v as usize / 100], TWO_DIGITS[v as usize % 100]);
        return out.extend_from_slice(&[high[0], high[1], low[0], low[1]]);
    }
    let mut digits = [b'0'; 20];
    let mut at = digits.len();
    let mut rest = v.unsigned_abs();
    while rest > 0 || at == digits.len() {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    let negative = v < 0;
    if negative {
        out.push(b'-');
    }
    let least = width
        .saturating_sub(usize::from(negative))
        .min(digits.len());
    out.extend_from_slice(&digits[at.min(digits.len() - least)..]);
}

/// A number field: padded unless `FM` says not to, with its ending.
fn number(out: &mut Vec<u8>, v: i64, width: usize, marks: Marks) {
    // The sign takes a place of its own.
    let width = match marks.fill {
        true => 0,
        false => width + usize::from(v < 0),
    };
    push_padded(out, v, width);
    ending(out, v, marks);
}

fn ending(out: &mut Vec<u8>, v: i64, marks: Marks) {
    if let Some(upper) = marks.ordinal {
        let last = (v.unsigned_abs() % 100) as u8;
        out.extend_from_slice(&ordinal(b'0' + last / 10, b'0' + last % 10, upper));
    }
}

/// A name in the case of its keyword, padded to `width` unless marked.
fn name(out: &mut Vec<u8>, text: &str, width: usize, marks: Marks) {
    let from = out.len();
    out.extend_from_slice(text.as_bytes());
    match marks.case {
        Case::Upper => out[from..].make_ascii_uppercase(),
        Case::Lower => out[from..].make_ascii_lowercase(),
        Case::Title => {}
    }
    if !marks.fill && !marks.locale && text.len() < width {
        out.resize(from + width, b' ');
    }
}

/// One of two words, as the keyword has them: with dots, or in lower case.
fn pick(out: &mut Vec<u8>, keyword: &str, marks: Marks, second: bool, words: [&str; 2]) {
    let [a, b] = [0, 1].map(|i| words[usize::from(second)].as_bytes()[i]);
    let from = out.len();
    match keyword.contains('.') {
        true => out.extend_from_slice(&[a, b'.', b, b'.']),
        false => out.extend_from_slice(&[a, b]),
    }
    if marks.case == Case::Lower {
        out[from..].make_ascii_lowercase();
    }
}

#[cold]
fn not_of_intervals() -> ExecError {
    ExecError::new(
        SqlState::InvalidDatetimeFormat,
        "invalid format specification for an interval value",
    )
    .with_hint("Intervals are not tied to specific calendar dates.")
}

/// Whether only a moment has the field, and an interval does not.
fn needs_calendar(key: DateKey) -> bool {
    use DateKey::*;
    matches!(
        key,
        Zone | ZoneHour
            | ZoneMinute
            | Offset
            | Era
            | MonthName(_)
            | DayName(_)
            | DayOfWeek
            | IsoDayOfWeek
    )
}

impl DateTemplate {
    /// The most bytes a time takes by it.
    pub(crate) fn widest(&self) -> usize {
        self.parts.len() * WIDEST
    }
}

/// Appends `m` as the template has it. There is room for [`WIDEST`] bytes
/// a part.
pub(crate) fn write(template: &DateTemplate, m: &Moment<'_>, out: &mut Vec<u8>) -> Result<()> {
    for part in &template.parts {
        match part {
            Part::Key(k, marks) => {
                if m.interval && needs_calendar(k.key) {
                    return Err(not_of_intervals());
                }
                match two_digits(k.key, m) {
                    Some(v) if !marks.fill && marks.ordinal.is_none() => {
                        out.extend_from_slice(&TWO_DIGITS[v]);
                    }
                    _ => field(k.key, k.name, *marks, m, out)?,
                }
            }
            Part::Text(c) | Part::Separator(c) | Part::Space(c) => match u8::try_from(*c) {
                Ok(b) if b.is_ascii() => out.push(b),
                _ => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            },
        }
    }
    Ok(())
}

/// The value of the most used fields, if it has no sign and no third digit.
#[inline(always)]
fn two_digits(key: DateKey, m: &Moment<'_>) -> Option<usize> {
    let v = match key {
        DateKey::Month => m.month.into(),
        DateKey::Day => m.day.into(),
        DateKey::Hour24 => m.hour,
        DateKey::Minute => m.min.into(),
        DateKey::Second => m.sec.into(),
        _ => return None,
    };
    usize::try_from(v).ok().filter(|&v| v < TWO_DIGITS.len())
}

/// `00` to `99`.
static TWO_DIGITS: [[u8; 2]; 100] = {
    let mut all = [[b'0'; 2]; 100];
    let mut v = 0;
    while v < 100 {
        all[v] = [b'0' + v as u8 / 10, b'0' + v as u8 % 10];
        v += 1;
    }
    all
};

// Not inlined: what each field is made of would be computed before the
// loop over the template, for every one of them.
#[inline(never)]
fn field(key: DateKey, word: &str, marks: Marks, m: &Moment<'_>, out: &mut Vec<u8>) -> Result<()> {
    match key {
        DateKey::Meridiem => pick(out, word, marks, m.hour % 24 >= 12, ["AM", "PM"]),
        DateKey::Era => pick(out, word, marks, m.year <= 0, ["AD", "BC"]),
        DateKey::Hour12 => {
            let hour = m.hour % 12;
            // A whole half day before zero is 12 with a place for a sign.
            let width = 2 + usize::from(m.hour < 0 && hour == 0);
            number(out, if hour == 0 { 12 } else { hour }, width, marks);
        }
        DateKey::Hour24 => number(out, m.hour, 2, marks),
        DateKey::Minute => number(out, m.min.into(), 2, marks),
        DateKey::Second => number(out, m.sec.into(), 2, marks),
        DateKey::Fraction(digits) => fraction(out, m.micros, digits, marks),
        DateKey::Millisecond => fraction(out, m.micros, 3, marks),
        DateKey::Microsecond => fraction(out, m.micros, 6, marks),
        DateKey::SecondOfDay => {
            let secs = m.hour * 3600 + i64::from(m.min) * 60 + i64::from(m.sec);
            number(out, secs, 0, marks);
        }
        DateKey::Zone => zone(out, m, marks)?,
        DateKey::ZoneHour => {
            out.push(sign(m.east));
            push_padded(out, i64::from(m.east.abs() / 3600), 2);
        }
        DateKey::ZoneMinute => push_padded(out, i64::from(m.east.abs() / 60 % 60), 2),
        DateKey::Offset => {
            out.push(sign(m.east));
            let width = if marks.fill { 0 } else { 2 };
            push_padded(out, i64::from(m.east.abs() / 3600), width);
            if m.east % 3600 != 0 {
                out.push(b':');
                push_padded(out, i64::from(m.east.abs() / 60 % 60), 2);
            }
        }
        DateKey::MonthName(whole) => {
            let month = MONTHS[(m.month as usize).wrapping_sub(1) % 12];
            let text = if whole { month } else { &month[..3] };
            name(out, text, if whole { 9 } else { 0 }, marks);
        }
        DateKey::DayName(whole) => {
            let day = DAYS[m.weekday() as usize];
            let text = if whole { day } else { &day[..3] };
            name(out, text, if whole { 9 } else { 0 }, marks);
        }
        DateKey::Month => number(out, m.month.into(), 2, marks),
        DateKey::DayOfYear => signed(out, m.day_of_year(), 3, marks),
        DateKey::IsoDayOfYear => {
            signed(out, iso::day_of_year(m.year, m.month, m.day), 3, marks);
        }
        DateKey::Day => signed(out, m.day, 2, marks),
        DateKey::DayOfWeek => signed(out, m.weekday() + 1, 0, marks),
        DateKey::IsoDayOfWeek => signed(out, (m.weekday() + 6) % 7 + 1, 0, marks),
        DateKey::Week => {
            signed(out, m.day_of_year().wrapping_sub(1) / 7 + 1, 2, marks);
        }
        DateKey::IsoWeek => signed(out, iso::week(m.year, m.month, m.day), 2, marks),
        DateKey::Quarter if m.month == 0 => {}
        DateKey::Quarter => signed(out, (m.month - 1) / 3 + 1, 0, marks),
        DateKey::Century => number(out, m.century().into(), 2, marks),
        DateKey::YearComma => {
            let year = m.shown(m.year);
            push_padded(out, i64::from(year / 1000), 0);
            out.push(b',');
            signed(
                out,
                year % 1000,
                3,
                Marks {
                    fill: false,
                    ..marks
                },
            );
        }
        DateKey::Year(digits) => of_year(out, m.shown(m.year), m, digits, marks),
        DateKey::IsoYear(digits) => of_year(out, m.shown(m.iso_year()), m, digits, marks),
        DateKey::Roman => roman(out, m, marks),
        DateKey::WeekOfMonth => signed(out, m.day.wrapping_sub(1) / 7 + 1, 0, marks),
        DateKey::Julian => signed(out, m.julian(), 0, marks),
        DateKey::Fixed => {}
    }
    Ok(())
}

/// A number whose sign, if it has one, is among its places.
fn signed(out: &mut Vec<u8>, v: i32, width: usize, marks: Marks) {
    push_padded(out, v.into(), if marks.fill { 0 } else { width });
    ending(out, v.into(), marks);
}

fn sign(east: i32) -> u8 {
    if east >= 0 { b'+' } else { b'-' }
}

/// The first digits of the microseconds, padded even after `FM`.
fn fraction(out: &mut Vec<u8>, micros: i32, digits: u8, marks: Marks) {
    let v = micros / 10i32.pow(6 - u32::from(digits));
    signed(
        out,
        v,
        digits.into(),
        Marks {
            fill: false,
            ..marks
        },
    );
}

/// The last digits of a year; the width goes by the year itself.
fn of_year(out: &mut Vec<u8>, year: i32, m: &Moment<'_>, digits: u8, marks: Marks) {
    let sign = usize::from(digits > 1 && m.shown(m.year) < 0);
    let v = match digits {
        4 => year,
        _ => year % 10i32.pow(digits.into()),
    };
    signed(out, v, usize::from(digits) + sign, marks);
}

fn zone(out: &mut Vec<u8>, m: &Moment<'_>, marks: Marks) -> Result<()> {
    let Some(zone) = m.zone else {
        return Ok(());
    };
    if zone.len() > 24 {
        return Err(ExecError::new(
            SqlState::DatetimeFieldOverflow,
            "time zone format value too long",
        ));
    }
    let from = out.len();
    out.extend_from_slice(zone.as_bytes());
    if marks.case == Case::Lower {
        out[from..].make_ascii_lowercase();
    }
    Ok(())
}

/// The month in Roman numbers. An interval's months count back from
/// December if negative, and whole years are December, or January before
/// zero.
fn roman(out: &mut Vec<u8>, m: &Moment<'_>, marks: Marks) {
    let month = match m.month {
        0 if m.year == 0 => return,
        0 if m.year > 0 => 12,
        0 => 1,
        negative @ ..0 => 13 + negative,
        month => month,
    };
    let text = ROMAN[month as usize - 1];
    name(
        out,
        text,
        4,
        Marks {
            locale: false,
            ..marks
        },
    );
}
