//! ISO weeks of a year, a month and a day (`date2isoweek` and its kin of
//! Postgres's `timestamp.c`), on whatever an interval has for them too.

use crate::scalar::dt_fields::{date2j, j2date};

/// The Julian day of the Monday of the first ISO week of `year`.
fn first_monday(year: i32) -> i32 {
    let day4 = date2j(year, 1, 4);
    // `j2day(day4 - 1)`: from Monday, 0.
    day4.wrapping_sub(day4.rem_euclid(7))
}

/// `isoweek2j`.
pub(super) fn week_start(year: i32, week: i32) -> i32 {
    week.wrapping_sub(1)
        .wrapping_mul(7)
        .wrapping_add(first_monday(year))
}

/// The ISO year of a date and the Monday it begins on.
fn year_of(year: i32, month: i32, day: i32) -> (i32, i32, i32) {
    let at = date2j(year, month, day);
    let (mut year, mut from) = (year, first_monday(year));
    if at < from {
        year = year.wrapping_sub(1);
        from = first_monday(year);
    }
    // The last days of a year may be of the next one's first week.
    if at.wrapping_sub(from) / 7 + 1 >= 52 {
        let next = first_monday(year.wrapping_add(1));
        if at >= next {
            return (year.wrapping_add(1), next, at);
        }
    }
    (year, from, at)
}

/// `date2isoweek`.
pub(super) fn week(year: i32, month: i32, day: i32) -> i32 {
    let (_, from, at) = year_of(year, month, day);
    at.wrapping_sub(from) / 7 + 1
}

/// `date2isoyear`.
pub(super) fn year(year: i32, month: i32, day: i32) -> i32 {
    year_of(year, month, day).0
}

/// `date2isoyearday`.
pub(super) fn day_of_year(year: i32, month: i32, day: i32) -> i32 {
    let (_, from, at) = year_of(year, month, day);
    at.wrapping_sub(from).wrapping_add(1)
}

/// `isoweek2date`, or `isoweekdate2date` where a day of the week is given,
/// 1 for Sunday.
pub(super) fn date(year: i32, week: i32, weekday: Option<i32>) -> (i32, i32, i32) {
    let monday = week_start(year, week);
    j2date(match weekday {
        None => monday,
        Some(d) if d > 1 => monday.wrapping_add(d).wrapping_sub(2),
        Some(_) => monday.wrapping_add(6),
    })
}
