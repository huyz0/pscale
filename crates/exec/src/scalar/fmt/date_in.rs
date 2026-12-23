//! `to_date` and `to_timestamp`: what a text says by a template
//! (`DCH_from_char`), and the time those fields make (`do_to_timestamp`)
//! in `date_make.rs`.

use super::date_keys::{Calendar, DAYS, DateKey, DateTemplate, MONTHS, ROMAN};
use super::date_text::{Name, Reader, invalid, set, spaces};
use super::{Part, is_separator, is_space};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::dt_parse::strtol;
use crate::scalar::dt_tables::{Abbrev, abbrev};
use crate::scalar::tz::Zone;

/// The zone a text names.
#[derive(Debug)]
pub(super) enum Place {
    /// Seconds east of UTC, by an abbreviation.
    East(i32),
    /// An abbreviation that a zone gives its meaning.
    Dynamic(Zone, Vec<u8>),
}

/// `TmFromChar`: the fields as read; 0 where there was none.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub calendar: Option<Calendar>,
    pub hour: i32,
    pub pm: i32,
    pub min: i32,
    pub sec: i32,
    pub second_of_day: i32,
    /// The day of the week from Sunday, 1.
    pub weekday: i32,
    pub day: i32,
    pub day_of_year: i32,
    pub month: i32,
    pub millis: i32,
    pub year: i32,
    pub bc: i32,
    pub week: i32,
    pub week_of_month: i32,
    pub century: i32,
    pub julian: i32,
    pub micros: i32,
    /// How many digits of a year the template asks for.
    pub year_digits: u8,
    /// Whether hours are those of a half day.
    pub twelve: bool,
    /// The sign of a numeric offset, 0 if there is none.
    pub zone_sign: i32,
    pub zone_hour: i32,
    pub zone_min: i32,
    pub place: Option<Place>,
    /// Digits of a second that the template asks for.
    pub precision: u8,
}

impl Reader<'_> {
    /// `OF`: hours, and minutes after a colon.
    #[inline(never)]
    fn offset(&mut self, out: &mut Found, name: Name<'_>) -> Result<()> {
        out.zone_sign = self.sign();
        self.int_to(&mut out.zone_hour, 2, name)?;
        if self.rest().first() == Some(&b':') {
            self.at += 1;
            self.int_to(&mut out.zone_min, 2, name)?;
        }
        Ok(())
    }

    /// `DecodeTimezoneAbbrevPrefix`: the longest abbreviation here.
    #[inline(never)]
    fn zone(&mut self, out: &mut Found, name: Name<'_>) -> Result<()> {
        let rest = self.rest();
        let letters = rest.iter().take(10).take_while(|b| b.is_ascii_alphabetic());
        let key: Vec<u8> = letters.map(u8::to_ascii_lowercase).collect();
        for len in (1..=key.len()).rev() {
            let place = match abbrev(&key[..len]) {
                Some(Abbrev::Standard(east) | Abbrev::Daylight(east)) => Place::East(east),
                Some(Abbrev::Dynamic(zone)) => Place::Dynamic(zone, rest[..len].to_vec()),
                None => continue,
            };
            out.place = Some(place);
            // An offset read before does not count.
            out.zone_sign = 0;
            self.at += len;
            return Ok(());
        }
        if key.is_empty() {
            return self.offset(out, name);
        }
        Err(invalid(
            rest,
            name,
            "Time zone abbreviation is not recognized.",
        ))
    }

    /// `Y,YYY`, as `sscanf` reads `%d,%03d`.
    #[inline(never)]
    fn year_with_comma(&mut self, out: &mut Found, name: Name<'_>) -> Result<()> {
        let rest = self.rest();
        let start = spaces(rest);
        let (thousands, n, _) = strtol(&rest[start..]);
        let comma = start + n;
        let read = (n > 0 && rest.get(comma) == Some(&b',')).then(|| {
            let from = comma + 1 + spaces(&rest[comma + 1..]);
            let (years, used, _) = strtol(&rest[from..rest.len().min(from + 3)]);
            (years as i32, from + used, used)
        });
        let Some((years, end, 1..)) = read else {
            return Err(ExecError::new(
                SqlState::InvalidDatetimeFormat,
                "invalid input string for \"Y,YYY\"",
            ));
        };
        set(
            &mut out.year,
            years.wrapping_add((thousands as i32).wrapping_mul(1000)),
            name,
        )?;
        out.year_digits = 4;
        self.at += end;
        Ok(())
    }

    fn field(&mut self, name: Name<'_>, out: &mut Found) -> Result<()> {
        let Name(k, marks) = name;
        // As many digits as the keyword has letters.
        let len = k.name.len();
        match k.key {
            DateKey::Fixed => return Ok(()),
            DateKey::Meridiem => {
                let words = match k.name.contains('.') {
                    true => ["a.m.", "p.m."],
                    false => ["am", "pm"],
                };
                let second = self.word(words, name)?;
                set(&mut out.pm, second as i32, name)?;
                out.twelve = true;
                return Ok(());
            }
            DateKey::Era => {
                let words = match k.name.contains('.') {
                    true => ["a.d.", "b.c."],
                    false => ["ad", "bc"],
                };
                let second = self.word(words, name)?;
                return set(&mut out.bc, second as i32, name);
            }
            DateKey::MonthName(whole) => {
                let words = MONTHS.iter().map(|m| if whole { *m } else { &m[..3] });
                let month = self.word(words, name)?;
                return set(&mut out.month, month as i32 + 1, name);
            }
            DateKey::Roman => {
                // The longer ones first: from December down.
                let month = self.word(ROMAN.iter().rev().copied(), name)?;
                return set(&mut out.month, 12 - month as i32, name);
            }
            DateKey::DayName(whole) => {
                let words = DAYS.iter().map(|d| if whole { *d } else { &d[..3] });
                let day = self.word(words, name)?;
                set(&mut out.weekday, day as i32, name)?;
                out.weekday += 1;
                return Ok(());
            }
            DateKey::Zone => return self.zone(out, name),
            DateKey::Offset => return self.offset(out, name),
            DateKey::ZoneHour => {
                out.zone_sign = self.sign();
                self.int_to(&mut out.zone_hour, 2, name)?;
                return Ok(());
            }
            DateKey::ZoneMinute => {
                if out.zone_sign == 0 {
                    out.zone_sign = 1;
                }
                self.int_to(&mut out.zone_min, 2, name)?;
                return Ok(());
            }
            DateKey::Hour12 => {
                self.int_to(&mut out.hour, 2, name)?;
                out.twelve = true;
            }
            DateKey::Hour24 => {
                self.int_to(&mut out.hour, 2, name)?;
            }
            DateKey::Minute => {
                self.int_to(&mut out.min, 2, name)?;
            }
            DateKey::Second => {
                self.int_to(&mut out.sec, 2, name)?;
            }
            DateKey::Millisecond => {
                // Both `25` and `250` are a quarter of a second.
                let used = self.int_to(&mut out.millis, 3, name)?;
                out.millis = scaled(out.millis, 3, used);
            }
            DateKey::Fraction(digits) => {
                out.precision = digits;
                let used = self.int_to(&mut out.micros, digits.into(), name)?;
                out.micros = scaled(out.micros, 6, used);
            }
            DateKey::Microsecond => {
                let used = self.int_to(&mut out.micros, 6, name)?;
                out.micros = scaled(out.micros, 6, used);
            }
            DateKey::SecondOfDay => {
                self.int_to(&mut out.second_of_day, len, name)?;
            }
            DateKey::Month => {
                self.int_to(&mut out.month, 2, name)?;
            }
            DateKey::DayOfYear | DateKey::IsoDayOfYear => {
                self.int_to(&mut out.day_of_year, 3, name)?;
            }
            DateKey::Day => {
                self.int_to(&mut out.day, 2, name)?;
            }
            DateKey::DayOfWeek => {
                self.int_to(&mut out.weekday, 1, name)?;
            }
            DateKey::IsoDayOfWeek => {
                self.int_to(&mut out.weekday, 1, name)?;
                out.weekday = out.weekday.wrapping_add(1);
                if out.weekday > 7 {
                    out.weekday = 1;
                }
            }
            DateKey::Week | DateKey::IsoWeek => {
                self.int_to(&mut out.week, 2, name)?;
            }
            // Read, and of no use: which of its days would it be?
            DateKey::Quarter => {
                self.int(1, name)?;
            }
            DateKey::Century => {
                self.int_to(&mut out.century, 2, name)?;
            }
            DateKey::YearComma => self.year_with_comma(out, name)?,
            DateKey::Year(digits) | DateKey::IsoYear(digits) => {
                let used = self.int_to(&mut out.year, digits.into(), name)?;
                if digits < 4 && used < 4 {
                    out.year = near_2020(out.year);
                }
                out.year_digits = digits;
            }
            DateKey::WeekOfMonth => {
                self.int_to(&mut out.week_of_month, 1, name)?;
            }
            DateKey::Julian => {
                self.int_to(&mut out.julian, 1, name)?;
            }
        }
        self.skip_ending(marks);
        Ok(())
    }
}

/// `v`, read from `used` bytes, as the first of `digits` digits.
fn scaled(v: i32, digits: u32, used: usize) -> i32 {
    match digits.checked_sub(used as u32) {
        Some(missing) if used > 0 => v.wrapping_mul(10i32.pow(missing)),
        _ => v,
    }
}

/// `adjust_partial_year_to_2020`: the year nearest to 2020 that ends so.
fn near_2020(year: i32) -> i32 {
    match year {
        ..70 => year.wrapping_add(2000),
        70..100 => year + 1900,
        100..520 => year + 2000,
        520..1000 => year + 1000,
        _ => year,
    }
}

/// `DCH_from_char`.
pub(super) fn read(template: &DateTemplate, text: &[u8]) -> Result<Found> {
    let mut out = Found::default();
    let standard = template.standard;
    let mut fixed = standard;
    let mut r = Reader {
        text,
        at: 0,
        parts: &template.parts,
        part: 0,
        extra: 0,
    };
    while let Some(part) = r.parts.get(r.part)
        && !r.rest().is_empty()
    {
        let is_key = matches!(part, Part::Key(..));
        let is_fixed = matches!(part, Part::Key(k, _) if k.key == DateKey::Fixed);
        if !fixed && !is_fixed && (is_key || r.part == 0) {
            r.skip_spaces();
        }
        match part {
            Part::Separator(c) | Part::Space(c) if standard => {
                if !r.takes(*c) {
                    return Err(unmatched("separator", *c));
                }
            }
            Part::Text(c) if standard => {
                if !r.takes(*c) {
                    return Err(unmatched("character", *c));
                }
            }
            Part::Separator(_) | Part::Space(_) if fixed => r.skip_char(),
            Part::Separator(_) | Part::Space(_) => {
                // One of the text for one of the template, or none if there
                // is none here.
                r.extra -= 1;
                if let Some(b) = r.rest().first()
                    && (is_space(*b) || is_separator(*b))
                {
                    r.at += 1;
                    r.extra += 1;
                }
            }
            // Any character for one of the template's, unless more than it
            // has were skipped before.
            Part::Text(_) if !fixed && r.extra > 0 => r.extra -= 1,
            Part::Text(_) => r.skip_char(),
            Part::Key(k, marks) => {
                set_calendar(&mut out, k.key)?;
                fixed |= is_fixed;
                r.field(Name(k, *marks), &mut out)?;
                if !fixed {
                    r.extra = 0;
                    r.skip_spaces();
                }
            }
        }
        r.part += 1;
    }
    if standard {
        let left = match r.part < r.parts.len() {
            true => Some("input string is too short for datetime format"),
            false => (spaces(r.rest()) < r.rest().len())
                .then_some("trailing characters remain in input string after datetime format"),
        };
        if let Some(message) = left {
            return Err(ExecError::new(SqlState::InvalidDatetimeFormat, message));
        }
    }
    Ok(out)
}

#[cold]
fn unmatched(what: &str, c: char) -> ExecError {
    ExecError::new(
        SqlState::InvalidDatetimeFormat,
        format!("unmatched format {what} \"{c}\""),
    )
}

/// `from_char_set_mode`.
fn set_calendar(out: &mut Found, key: DateKey) -> Result<()> {
    let Some(calendar) = key.calendar() else {
        return Ok(());
    };
    if out.calendar.is_some_and(|c| c != calendar) {
        return Err(ExecError::new(
            SqlState::InvalidDatetimeFormat,
            "invalid combination of date conventions",
        )
        .with_hint(
            "Do not mix Gregorian and ISO week date conventions in a formatting template.",
        ));
    }
    out.calendar = Some(calendar);
    Ok(())
}
