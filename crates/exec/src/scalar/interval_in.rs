//! `interval` input: `DecodeInterval` of Postgres's `datetime.c`, ported
//! line by line.

use super::datetime::{USECS_PER_DAY, parse_error};
use super::dt_fields::decode_clock;
use super::dt_parse::{self, DtErr, Fields, Ftype, frac_value, strtoint, strtol};
use super::dt_tables::{self, DTK_EARLY, DTK_LATE, Kind};
use super::dt_units::{Unit, Word, word};
use super::interval::{fields_of, out_of_range, range, round};
use super::interval_iso::decode_iso;
use super::{IntervalStyle, Style};
use crate::error::Result;
use crate::types::Interval;

pub(super) const HOUR: i64 = 3_600_000_000;
pub(super) const MINUTE: i64 = 60_000_000;
pub(super) const SECOND: i64 = 1_000_000;

/// `struct pg_itm_in`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Parts {
    micros: i64,
    days: i32,
    months: i32,
    years: i32,
}

type Step = std::result::Result<(), DtErr>;

/// `None`, an overflow, as the error of a field.
fn fits<T>(v: Option<T>) -> std::result::Result<T, DtErr> {
    v.ok_or(DtErr::FieldOverflow)
}

impl Parts {
    /// `AdjustFractMicroseconds`: `frac` of `scale` microseconds, rounded.
    pub(super) fn fraction(&mut self, frac: f64, scale: i64) -> Step {
        let frac = frac * scale as f64;
        let mut us = frac as i64;
        let rest = frac - us as f64;
        if rest > 0.5 {
            us += 1;
        } else if rest < -0.5 {
            us -= 1;
        }
        self.micros = fits(self.micros.checked_add(us))?;
        Ok(())
    }

    /// `AdjustMicroseconds`: `val` and `frac` times `scale` microseconds.
    pub(super) fn time(&mut self, val: i64, frac: f64, scale: i64) -> Step {
        let us = val.checked_mul(scale);
        self.micros = fits(us.and_then(|us| self.micros.checked_add(us)))?;
        self.fraction(frac, scale)
    }

    /// `AdjustDays` and `AdjustFractDays`: `val` and `frac` times `scale`
    /// days.
    pub(super) fn days(&mut self, val: i64, frac: f64, scale: i32) -> Step {
        let days = i32::try_from(val).ok().and_then(|v| v.checked_mul(scale));
        self.days = fits(days.and_then(|d| self.days.checked_add(d)))?;
        self.part_days(frac, scale)
    }

    pub(super) fn part_days(&mut self, frac: f64, scale: i32) -> Step {
        let frac = frac * f64::from(scale);
        let days = frac as i32;
        self.days = fits(self.days.checked_add(days))?;
        self.fraction(frac - f64::from(days), USECS_PER_DAY)
    }

    /// `AdjustMonths`; a fraction is of 30 days.
    pub(super) fn months(&mut self, val: i64, frac: f64) -> Step {
        let months = i32::try_from(val).ok();
        self.months = fits(months.and_then(|m| self.months.checked_add(m)))?;
        self.part_days(frac, 30)
    }

    /// `AdjustYears` and `AdjustFractYears`: `val` and `frac` times
    /// `scale` years.
    pub(super) fn years(&mut self, val: i64, frac: f64, scale: i32) -> Step {
        let years = i32::try_from(val).ok().and_then(|v| v.checked_mul(scale));
        self.years = fits(years.and_then(|y| self.years.checked_add(y)))?;
        let months = (frac * f64::from(scale) * 12.0).round_ties_even() as i32;
        self.months = fits(self.months.checked_add(months))?;
        Ok(())
    }

    /// A number of `unit`s; the bit of the field it set.
    pub(super) fn add(
        &mut self,
        val: i64,
        frac: f64,
        unit: Unit,
    ) -> std::result::Result<u32, DtErr> {
        let bit = match unit {
            Unit::Microsecond => {
                self.time(val, frac, 1)?;
                14
            }
            Unit::Millisecond => {
                self.time(val, frac, 1_000)?;
                13
            }
            Unit::Second => {
                self.time(val, frac, SECOND)?;
                if frac != 0.0 {
                    // Milliseconds and microseconds too, then.
                    return Ok(0b111 << 12);
                }
                12
            }
            Unit::Minute => {
                self.time(val, frac, MINUTE)?;
                11
            }
            Unit::Hour => {
                self.time(val, frac, HOUR)?;
                10
            }
            Unit::Day => {
                self.days(val, frac, 1)?;
                3
            }
            Unit::Week => {
                self.days(val, frac, 7)?;
                24
            }
            Unit::Month => {
                self.months(val, frac)?;
                1
            }
            Unit::Year => {
                self.years(val, frac, 1)?;
                2
            }
            Unit::Decade => {
                self.years(val, frac, 10)?;
                25
            }
            Unit::Century => {
                self.years(val, frac, 100)?;
                26
            }
            Unit::Millennium => {
                self.years(val, frac, 1_000)?;
                27
            }
            _ => return Err(DtErr::BadFormat),
        };
        Ok(1 << bit)
    }

    pub(super) fn negated(self) -> std::result::Result<Parts, DtErr> {
        Ok(Parts {
            micros: fits(self.micros.checked_neg())?,
            days: fits(self.days.checked_neg())?,
            months: fits(self.months.checked_neg())?,
            years: fits(self.years.checked_neg())?,
        })
    }

    /// `itmin2interval`.
    pub(super) fn interval(self) -> Result<Interval> {
        let months = i64::from(self.years) * 12 + i64::from(self.months);
        Ok(Interval {
            months: i32::try_from(months).map_err(|_| out_of_range())?,
            days: self.days,
            micros: self.micros,
        })
    }
}

/// What an input names.
enum Decoded {
    Delta(Parts),
    Late,
    Early,
}

/// `DTK_TIME_M`.
const TIME_M: u32 = dt_tables::TIME_M;

/// `DecodeTimeForInterval`.
fn hours(s: &[u8], fields: i32, parts: &mut Parts) -> Step {
    let t = decode_clock(s, fields == range::MINUTE | range::SECOND)?;
    let us = i64::from(t.min) * MINUTE + i64::from(t.sec) * SECOND + i64::from(t.fsec);
    parts.micros = fits(t.hour.checked_mul(HOUR).and_then(|h| h.checked_add(us)))?;
    Ok(())
}

/// The unit of a last number without one: the finest field of the type.
fn default_unit(fields: i32) -> Unit {
    let has = |bit| fields & bit != 0;
    if has(range::SECOND) {
        Unit::Second
    } else if has(range::MINUTE) {
        Unit::Minute
    } else if has(range::HOUR) {
        Unit::Hour
    } else if has(range::DAY) {
        Unit::Day
    } else if has(range::MONTH) {
        Unit::Month
    } else {
        Unit::Year
    }
}

/// A field's number: the whole part and the fraction, both negated by a
/// sign. `years-months` counts as months.
fn number(field: &[u8], unit: &mut Unit) -> std::result::Result<(i64, f64), DtErr> {
    let (val, n, range) = strtol(field);
    if range {
        return Err(DtErr::FieldOverflow);
    }
    let minus = field[0] == b'-';
    match field.get(n) {
        None => Ok((val, 0.0)),
        Some(b'-') => {
            let (months, m) = strtoint(&field[n + 1..])?;
            if !(0..12).contains(&months) {
                return Err(DtErr::FieldOverflow);
            }
            if n + 1 + m != field.len() {
                return Err(DtErr::BadFormat);
            }
            *unit = Unit::Month;
            let months = i64::from(if minus { -months } else { months });
            let all = val.checked_mul(12).and_then(|v| v.checked_add(months));
            Ok((fits(all)?, 0.0))
        }
        Some(b'.') => {
            if !field[n + 1..].iter().all(u8::is_ascii_digit) {
                return Err(DtErr::BadFormat);
            }
            let frac = if n + 1 == field.len() {
                0.0
            } else {
                frac_value(&field[n..])
            };
            Ok((val, if minus { -frac } else { frac }))
        }
        Some(_) => Err(DtErr::BadFormat),
    }
}

/// `DecodeInterval`.
fn decode(f: &Fields, fields: i32, sql: bool) -> std::result::Result<Decoded, DtErr> {
    // In the SQL standard's style, a leading minus is for every field if
    // no other has a sign.
    let signed = |i: usize| matches!(f.get(i).first(), Some(b'-' | b'+'));
    let all_negative = sql && f.n > 0 && f.get(0)[0] == b'-' && !(1..f.n).any(signed);
    let mut parts = Parts::default();
    let mut found = None;
    let mut unit = None;
    let (mut fmask, mut ago, mut waiting) = (0u32, false, false);
    // Backwards, to see units before their numbers.
    for i in (0..f.n).rev() {
        let field = f.get(i);
        let tmask;
        match f.ty(i) {
            Ftype::Time => {
                hours(field, fields, &mut parts)?;
                if all_negative {
                    parts.micros = -parts.micros;
                }
                (tmask, unit, waiting) = (TIME_M, Some(Unit::Day), false);
            }
            // A signed `hh:mm[:ss]`.
            Ftype::Tz
                if field[1..].contains(&b':') && hours(&field[1..], fields, &mut parts).is_ok() =>
            {
                if field[0] == b'-' || all_negative {
                    parts.micros = -parts.micros;
                }
                (tmask, unit, waiting) = (TIME_M, Some(Unit::Day), false);
            }
            Ftype::Tz | Ftype::Date | Ftype::Number => {
                let mut of = unit.unwrap_or_else(|| default_unit(fields));
                let (mut val, mut frac) = number(field, &mut of)?;
                if all_negative {
                    (val, frac) = (if val > 0 { -val } else { val }, -frac.abs());
                }
                tmask = parts.add(val, frac, of)?;
                unit = Some(if of == Unit::Hour { Unit::Day } else { of });
                waiting = false;
            }
            Ftype::String | Ftype::Special => {
                // No two units in a row.
                if waiting {
                    return Err(DtErr::BadFormat);
                }
                match word(field) {
                    Some(Word::Filler) => {
                        unit = None;
                        continue;
                    }
                    Some(Word::Unit(u)) => {
                        (tmask, unit, waiting) = (0, Some(u), true);
                    }
                    Some(Word::Ago) if i == f.n - 1 => {
                        (tmask, ago) = (0, true);
                        // A number before it has no unit.
                        unit = Some(Unit::Zone);
                    }
                    Some(Word::Ago) => return Err(DtErr::BadFormat),
                    None => match dt_tables::special(field) {
                        Some((Kind::IgnoreDtf, _)) => {
                            unit = None;
                            continue;
                        }
                        // Nothing may follow an infinity.
                        Some((Kind::Reserv, v @ (DTK_LATE | DTK_EARLY))) if i == f.n - 1 => {
                            tmask = dt_tables::DATE_M | TIME_M;
                            found = Some(v);
                            unit = Some(Unit::Zone);
                        }
                        // A date's field, which counts nothing: only
                        // `years-months` may be before it.
                        Some((Kind::Units, _)) => {
                            (tmask, unit, waiting) = (0, Some(Unit::Zone), true);
                        }
                        _ => return Err(DtErr::BadFormat),
                    },
                }
            }
        }
        if tmask & fmask != 0 {
            return Err(DtErr::BadFormat);
        }
        fmask |= tmask;
    }
    if fmask == 0 || waiting {
        return Err(DtErr::BadFormat);
    }
    Ok(match found {
        Some(DTK_LATE) => Decoded::Late,
        Some(_) => Decoded::Early,
        None if ago => Decoded::Delta(parts.negated()?),
        None => Decoded::Delta(parts),
    })
}

/// Digits at the start of `s`, at most nine, as a number; and the rest.
#[inline]
fn digits(s: &[u8]) -> Option<(i64, &[u8])> {
    let mut v = 0;
    let mut n = 0;
    while let Some(d) = s.get(n).filter(|d| d.is_ascii_digit() && n < 10) {
        v = v * 10 + i64::from(d - b'0');
        n += 1;
    }
    (1..=9).contains(&n).then(|| (v, &s[n..]))
}

/// An interval as `interval_out` writes it in the style `postgres`, which
/// has a unit for every number and so reads alike whatever the type:
/// `[1 year ][2 mons ][-3 days ][-04:05:06.07]`; `None` for any other.
fn written(s: &[u8]) -> Option<Interval> {
    let mut v = Interval::default();
    let (mut rest, mut after) = (s, 0);
    loop {
        let minus = rest.first() == Some(&b'-');
        let signed = minus || rest.first() == Some(&b'+');
        let sign = if minus { -1 } else { 1 };
        let (n, more) = digits(&rest[usize::from(signed)..])?;
        if let Some(clock) = more.strip_prefix(b":") {
            v.micros = sign * written_clock(n, clock)?;
            return Some(v);
        }
        let word = more.strip_prefix(b" ")?;
        let end = word.iter().position(|&c| c == b' ').unwrap_or(word.len());
        let n = i32::try_from(sign * n).ok()?;
        // Each unit once, the longer ones first.
        let unit = match &word[..end] {
            b"year" | b"years" => {
                v.months = n.checked_mul(12)?;
                1
            }
            b"mon" | b"mons" => {
                v.months = v.months.checked_add(n)?;
                2
            }
            b"day" | b"days" => {
                v.days = n;
                3
            }
            _ => return None,
        };
        if unit <= after {
            return None;
        }
        after = unit;
        match &word[end..] {
            [] => return Some(v),
            more => rest = &more[1..],
        }
    }
}

/// `mm:ss[.ffffff]` after so many hours, in microseconds.
#[inline]
fn written_clock(hours: i64, s: &[u8]) -> Option<i64> {
    let two = |a: u8, b: u8| {
        let digits = a.is_ascii_digit() && b.is_ascii_digit();
        let v = i64::from(a) * 10 + i64::from(b) - 11 * i64::from(b'0');
        (digits && v < 60).then_some(v)
    };
    let &[a, b, b':', c, d, ref rest @ ..] = s else {
        return None;
    };
    let fraction = match rest {
        [] => 0,
        [b'.', digits @ ..] if (1..=6).contains(&digits.len()) => {
            let mut v = 0;
            for i in 0..6 {
                let c = digits.get(i).copied().unwrap_or(b'0');
                if !c.is_ascii_digit() {
                    return None;
                }
                v = v * 10 + i64::from(c - b'0');
            }
            v
        }
        _ => return None,
    };
    let secs = (hours * 60 + two(a, b)?) * 60 + two(c, d)?;
    Some(secs * SECOND + fraction)
}

/// `interval_in`. The typmod says what a number without a unit counts,
/// but only a literal is read by its type's; a cast from text reads with
/// -1 and rounds after.
pub fn interval_in(s: &[u8], typmod: i32, style: &Style) -> Result<Interval> {
    let sql = style.interval == IntervalStyle::SqlStandard;
    if let Some(v) = written(s).filter(|_| !sql) {
        return round(v, typmod);
    }
    let mut decoded =
        dt_parse::parse(s, dt_parse::BUF).and_then(|f| decode(&f, fields_of(typmod), sql));
    if matches!(decoded, Err(DtErr::BadFormat)) {
        decoded = decode_iso(s).map(Decoded::Delta);
    }
    let v = match decoded {
        Ok(Decoded::Delta(parts)) => parts.interval()?,
        Ok(Decoded::Late) => Interval::INFINITY,
        Ok(Decoded::Early) => Interval::NEG_INFINITY,
        Err(DtErr::FieldOverflow) => {
            return Err(parse_error(DtErr::IntervalOverflow, None, "interval", s));
        }
        Err(e) => return Err(parse_error(e, None, "interval", s)),
    };
    round(v, typmod)
}
