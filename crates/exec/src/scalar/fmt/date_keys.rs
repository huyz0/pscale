//! The keywords of date and time templates (`DCH_keywords`).

use super::{Keyword, Part, itself, parse};
use crate::error::{ExecError, Result, SqlState};

/// What a keyword stands for; where the case of a name or a pair of dots
/// matters, the keyword's name says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DateKey {
    Era,
    Meridiem,
    Century,
    /// The day's name, whole or its first three letters.
    DayName(bool),
    DayOfYear,
    Day,
    DayOfWeek,
    /// The first digits of a second's fraction.
    Fraction(u8),
    /// The whole template is of fixed width.
    Fixed,
    Hour24,
    Hour12,
    IsoDayOfYear,
    IsoDayOfWeek,
    IsoWeek,
    IsoYear(u8),
    Julian,
    Minute,
    Month,
    /// The month's name, whole or its first three letters.
    MonthName(bool),
    Millisecond,
    Offset,
    Quarter,
    Roman,
    SecondOfDay,
    Second,
    ZoneHour,
    ZoneMinute,
    Zone,
    Microsecond,
    Week,
    WeekOfMonth,
    YearComma,
    Year(u8),
}

/// Which calendar a field belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Calendar {
    Gregorian,
    IsoWeek,
}

impl DateKey {
    /// `is_digit`: whether it reads a number.
    pub(super) fn is_digit(self) -> bool {
        use DateKey::*;
        !matches!(
            self,
            Era | Meridiem | DayName(_) | Fixed | MonthName(_) | Offset | Roman | ZoneHour | Zone
        )
    }

    /// `date_mode`.
    pub(super) fn calendar(self) -> Option<Calendar> {
        use DateKey::*;
        match self {
            DayOfYear | Day | DayOfWeek | Month | MonthName(_) | Roman | Week | WeekOfMonth
            | YearComma | Year(_) => Some(Calendar::Gregorian),
            IsoDayOfYear | IsoDayOfWeek | IsoWeek | IsoYear(_) => Some(Calendar::IsoWeek),
            _ => None,
        }
    }
}

const fn word(name: &'static str, key: DateKey) -> Keyword<DateKey> {
    Keyword { name, key }
}

/// Of those with one beginning, the longer first, as Postgres has them.
static KEYWORDS: [Keyword<DateKey>; 58] = {
    use DateKey::*;
    [
        word("A.D.", Era),
        word("A.M.", Meridiem),
        word("AD", Era),
        word("AM", Meridiem),
        word("B.C.", Era),
        word("BC", Era),
        word("CC", Century),
        word("DAY", DayName(true)),
        word("DDD", DayOfYear),
        word("DD", Day),
        word("DY", DayName(false)),
        word("Day", DayName(true)),
        word("Dy", DayName(false)),
        word("D", DayOfWeek),
        word("FF1", Fraction(1)),
        word("FF2", Fraction(2)),
        word("FF3", Fraction(3)),
        word("FF4", Fraction(4)),
        word("FF5", Fraction(5)),
        word("FF6", Fraction(6)),
        word("FX", Fixed),
        word("HH24", Hour24),
        word("HH12", Hour12),
        word("HH", Hour12),
        word("IDDD", IsoDayOfYear),
        word("ID", IsoDayOfWeek),
        word("IW", IsoWeek),
        word("IYYY", IsoYear(4)),
        word("IYY", IsoYear(3)),
        word("IY", IsoYear(2)),
        word("I", IsoYear(1)),
        word("J", Julian),
        word("MI", Minute),
        word("MM", Month),
        word("MONTH", MonthName(true)),
        word("MON", MonthName(false)),
        word("MS", Millisecond),
        word("Month", MonthName(true)),
        word("Mon", MonthName(false)),
        word("OF", Offset),
        word("P.M.", Meridiem),
        word("PM", Meridiem),
        word("Q", Quarter),
        word("RM", Roman),
        word("SSSSS", SecondOfDay),
        word("SSSS", SecondOfDay),
        word("SS", Second),
        word("TZH", ZoneHour),
        word("TZM", ZoneMinute),
        word("TZ", Zone),
        word("US", Microsecond),
        word("WW", Week),
        word("W", WeekOfMonth),
        word("Y,YYY", YearComma),
        word("YYYY", Year(4)),
        word("YYY", Year(3)),
        word("YY", Year(2)),
        word("Y", Year(1)),
    ]
};

/// A template of dates and times.
#[derive(Debug)]
pub(crate) struct DateTemplate {
    pub(super) parts: Vec<Part<DateKey>>,
    /// Whether it is one of the SQL standard: its text must be matched
    /// exactly, and all of the input.
    pub(super) standard: bool,
}

impl DateTemplate {
    /// The most bytes of parts for a byte of text.
    pub(crate) const SIZE: usize = size_of::<Part<DateKey>>();

    pub(crate) fn read(text: &str) -> DateTemplate {
        let Ok(parts) = parse(text, &KEYWORDS, true, |s| itself(s, true));
        DateTemplate {
            parts,
            standard: false,
        }
    }

    /// The same as the SQL standard has it, with few separators.
    pub(crate) fn standard(text: &str) -> Result<DateTemplate> {
        let parts = parse(text, &KEYWORDS, true, |s| {
            let mut chars = s.chars();
            let c = chars.next().unwrap_or_default();
            let part = match c {
                ' ' => Part::Space(c),
                '-' | '.' | '/' | ',' | '\'' | ':' | ';' => Part::Separator(c),
                _ => {
                    return Err(ExecError::new(
                        SqlState::InvalidDatetimeFormat,
                        format!("invalid datetime format separator: \"{c}\""),
                    ));
                }
            };
            Ok((part, chars.as_str()))
        })?;
        Ok(DateTemplate {
            parts,
            // Without a template there is nothing to match.
            standard: !text.is_empty(),
        })
    }

    /// What its keywords are of: a date, a time of day, and a zone
    /// (`DCH_datetime_type`).
    pub(super) fn has(&self) -> (bool, bool, bool) {
        use DateKey::*;
        let (mut date, mut time, mut zone) = (false, false, false);
        for part in &self.parts {
            let Part::Key(k, _) = part else { continue };
            match k.key {
                // Postgres forgets the week of the ISO year.
                Fixed | IsoWeek => {}
                Meridiem | Hour12 | Hour24 | Minute | Second | Millisecond | Microsecond
                | Fraction(_) | SecondOfDay => time = true,
                Zone | Offset | ZoneHour | ZoneMinute => zone = true,
                _ => date = true,
            }
        }
        (date, time, zone)
    }
}

/// The names of the months.
pub(super) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The names of the days.
pub(super) const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// The months in Roman numbers.
pub(super) const ROMAN: [&str; 12] = [
    "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII",
];
