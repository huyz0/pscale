//! POSIX time zone strings, such as `EST5EDT,J60,J300`: `tzparse` of
//! Postgres's `localtime.c`.

use super::state::{Kind, State};

const DAY: i32 = 86_400;
const HOUR: i32 = 3_600;
/// `TZDEFRULESTRING`: where a daylight name comes without rules.
const DEFAULT_RULES: &[u8] = b",M3.2.0,M11.1.0";
const MONTHS: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Which day of the year, and the second of it.
enum Day {
    /// `Jn`: 1 to 365, February 29 never counted.
    Julian(i32),
    /// `n`: 0 to 365.
    OfYear(i32),
    /// `Mm.w.d`.
    Month { month: i32, week: i32, day: i32 },
}

struct Rule {
    day: Day,
    time: i32,
}

/// What is left to read.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn eat(&mut self, c: u8) -> bool {
        let is = self.0.first() == Some(&c);
        if is {
            self.0 = &self.0[1..];
        }
        is
    }

    /// `getnum`: digits, `None` as soon as they pass `max`.
    fn number(&mut self, min: i32, max: i32) -> Option<i32> {
        let mut n = None;
        while let Some(d) = self.0.first().filter(|d| d.is_ascii_digit()) {
            let next = n.unwrap_or(0) * 10 + i32::from(d - b'0');
            if next > max {
                return None;
            }
            n = Some(next);
            self.0 = &self.0[1..];
        }
        n.filter(|n| *n >= min)
    }

    /// `getoffset`: `[+-]hh[:mm[:ss]]`.
    fn offset(&mut self) -> Option<i32> {
        let negative = self.eat(b'-');
        if !negative {
            self.eat(b'+');
        }
        let mut secs = self.number(0, 24 * 7 - 1)? * HOUR;
        if self.eat(b':') {
            secs += self.number(0, 59)? * 60;
            if self.eat(b':') {
                secs += self.number(0, 60)?;
            }
        }
        Some(if negative { -secs } else { secs })
    }

    /// `getzname`, or `getqzname` of `<...>`.
    fn name(&mut self) -> Option<&'a [u8]> {
        let quoted = self.eat(b'<');
        let ends = |c: &u8| match quoted {
            true => *c == b'>',
            false => c.is_ascii_digit() || matches!(c, b',' | b'-' | b'+'),
        };
        let end = self.0.iter().position(ends);
        let (name, rest) = self.0.split_at(end.unwrap_or(self.0.len()));
        self.0 = rest;
        (!quoted || self.eat(b'>')).then_some(name)
    }

    /// `getrule`.
    fn rule(&mut self) -> Option<Rule> {
        let day = if self.eat(b'J') {
            Day::Julian(self.number(1, 365)?)
        } else if self.eat(b'M') {
            let month = self.number(1, 12)?;
            let week = self.eat(b'.').then(|| self.number(1, 5))??;
            let day = self.eat(b'.').then(|| self.number(0, 6))??;
            Day::Month { month, week, day }
        } else {
            Day::OfYear(self.number(0, 365)?)
        };
        let time = match self.eat(b'/') {
            true => self.offset()?,
            false => 2 * HOUR,
        };
        Some(Rule { day, time })
    }
}

fn is_leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn month_days(year: i32, month: i32) -> i32 {
    MONTHS[month as usize - 1] + i32::from(month == 2 && is_leap(year))
}

/// `transtime`: when in `year` the rule takes effect, in seconds of UTC,
/// where clocks were `offset` behind it.
fn second_of_year(year: i32, rule: &Rule, offset: i32) -> i32 {
    let day = match rule.day {
        Day::Julian(d) => d - 1 + i32::from(is_leap(year) && d >= 60),
        Day::OfYear(d) => d,
        Day::Month { month, week, day } => {
            // Zeller's congruence: the weekday of the month's first day.
            let m = (month + 9) % 12 + 1;
            let y = if month <= 2 { year - 1 } else { year };
            let (century, y) = (y / 100, y % 100);
            let first = (26 * m - 2) / 10 + 1 + y + y / 4 + century / 4 - 2 * century;
            let mut d = (day - first.rem_euclid(7)).rem_euclid(7);
            for _ in 1..week {
                if d + 7 >= month_days(year, month) {
                    break;
                }
                d += 7;
            }
            d + (1..month).map(|m| month_days(year, m)).sum::<i32>()
        }
    };
    day * DAY + rule.time + offset
}

/// `tzparse`; `None` for what is no such string.
pub(super) fn parse(s: &[u8]) -> Option<State> {
    let mut r = Reader(s);
    let std = r.name()?;
    if r.0.is_empty() {
        return None;
    }
    let std_offset = r.offset()?;
    let kind = |offset: i32, dst, name: usize| {
        let name = u8::try_from(name).ok()?;
        Some(Kind {
            offset: -offset,
            dst,
            name,
        })
    };
    let mut state = State {
        kinds: vec![kind(std_offset, false, 0)?].into(),
        chars: [std, b"\0"].concat().into(),
        ..State::default()
    };
    if r.0.is_empty() {
        return Some(state);
    }
    let dst = r.name().filter(|n| !n.is_empty())?;
    let dst_offset = match r.0.first() {
        None | Some(b',' | b';') => std_offset - HOUR,
        Some(_) => r.offset()?,
    };
    if r.0.is_empty() {
        r = Reader(DEFAULT_RULES);
    }
    if !r.eat(b',') && !r.eat(b';') {
        return None;
    }
    let start = r.rule()?;
    let end = r.eat(b',').then(|| r.rule())??;
    if !r.0.is_empty() {
        return None;
    }
    state
        .kinds
        .to_mut()
        .push(kind(dst_offset, true, std.len() + 1)?);
    let chars = state.chars.to_mut();
    chars.extend_from_slice(dst);
    chars.push(0);
    repeat(&mut state, &start, &end, std_offset, dst_offset);
    state.steps();
    Some(state)
}

/// Two transitions a year for as long as the calendar takes to repeat,
/// from 200 years before 1970.
fn repeat(state: &mut State, start: &Rule, end: &Rule, std_offset: i32, dst_offset: i32) {
    let from = 1970 - 200;
    let days = (from..1970).map(|y| 365 + i64::from(is_leap(y)));
    let mut january = -days.sum::<i64>() * i64::from(DAY);
    let mut to = from + 401;
    let mut year = from;
    while year < to {
        let mut starts = second_of_year(year, start, std_offset);
        let mut ends = second_of_year(year, end, dst_offset);
        let length = (365 + i32::from(is_leap(year))) * DAY;
        let reversed = ends < starts;
        if reversed {
            std::mem::swap(&mut starts, &mut ends);
        }
        if reversed || starts < ends && ends - starts < length + std_offset - dst_offset {
            state.ats.push(january + i64::from(starts));
            state.types.push(u8::from(!reversed));
            state.ats.push(january + i64::from(ends));
            state.types.push(u8::from(reversed));
            to = year + 401;
        }
        january += i64::from(length);
        year += 1;
        // `TZ_MAX_TIMES`.
        if state.ats.len() > 2000 - 2 {
            break;
        }
    }
    if state.ats.is_empty() {
        // Daylight time all year.
        state.kinds.to_mut().remove(0);
    } else if year - from > 400 {
        (state.goback, state.goahead) = (true, true);
    }
}
