//! ISO 8601 intervals: `DecodeISO8601Interval` of Postgres's `datetime.c`.

use super::dt_parse::DtErr;
use super::interval_in::{HOUR, MINUTE, Parts, SECOND};

/// What is left of an ISO 8601 interval.
struct Iso<'a>(&'a [u8]);

impl Iso<'_> {
    /// `ParseISO8601Number`: what `strtod` reads, as a whole part and a
    /// fraction; and how many digits it starts with.
    fn number(&mut self) -> std::result::Result<(i64, f64, usize), DtErr> {
        let s = self.0;
        if !s
            .first()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'.'))
        {
            return Err(DtErr::BadFormat);
        }
        let digits = |at: usize| s[at..].iter().take_while(|c| c.is_ascii_digit()).count();
        let sign = usize::from(s[0] == b'-');
        let width = digits(sign);
        let mut end = sign + width;
        let mut any = width;
        if s.get(end) == Some(&b'.') {
            let more = digits(end + 1);
            any += more;
            end += 1 + more;
        }
        if any == 0 {
            return Err(DtErr::BadFormat);
        }
        if matches!(s.get(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(s.get(end + 1), Some(b'+' | b'-')));
            let more = s
                .get(end + 1 + sign..)
                .map_or(0, |_| digits(end + 1 + sign));
            if more > 0 {
                end += 1 + sign + more;
            }
        }
        let text = std::str::from_utf8(&s[..end]).unwrap_or_default();
        let val: f64 = text.parse().map_err(|_| DtErr::BadFormat)?;
        let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
        let zero = !mantissa.bytes().any(|c| matches!(c, b'1'..=b'9'));
        if val.is_infinite() || !zero && !val.is_normal() {
            // `strtod` raises `ERANGE`.
            return Err(DtErr::BadFormat);
        }
        if !(-1.0e15..=1.0e15).contains(&val) {
            return Err(DtErr::FieldOverflow);
        }
        self.0 = &s[end..];
        let whole = val.trunc();
        Ok((whole as i64, val - whole, width))
    }

    /// The next byte, 0 at the end.
    fn byte(&mut self) -> u8 {
        let Some((&c, rest)) = self.0.split_first() else {
            return 0;
        };
        self.0 = rest;
        c
    }
}

/// `DecodeISO8601Interval`: `P1Y2M3DT4H5M6S` and the alternative forms.
pub(super) fn decode_iso(s: &[u8]) -> std::result::Result<Parts, DtErr> {
    let mut p = Parts::default();
    if s.len() < 2 || s[0] != b'P' {
        return Err(DtErr::BadFormat);
    }
    let mut r = Iso(&s[1..]);
    let (mut date, mut any) = (true, false);
    while let Some(&c) = r.0.first() {
        if c == b'T' {
            r.byte();
            (date, any) = (false, false);
            continue;
        }
        let (val, frac, width) = r.number()?;
        let unit = r.byte();
        match (date, unit) {
            (true, b'Y') => p.years(val, frac, 1)?,
            (true, b'M') => p.months(val, frac)?,
            (true, b'W') => p.days(val, frac, 7)?,
            (true, b'D') => p.days(val, frac, 1)?,
            // `yyyymmdd`.
            (true, b'T' | 0) if width == 8 && !any => {
                p.years(val / 10_000, 0.0, 1)?;
                p.months(val / 100 % 100, 0.0)?;
                p.days(val % 100, frac, 1)?;
                if unit == 0 {
                    return Ok(p);
                }
                date = false;
                continue;
            }
            // `yyyy-mm-dd`, or as much of it.
            (true, b'T' | 0 | b'-') if !any => {
                p.years(val, frac, 1)?;
                let mut next = unit;
                if next == b'-' {
                    let (val, frac, _) = r.number()?;
                    p.months(val, frac)?;
                    next = r.byte();
                }
                if unit == b'-' && next == b'-' {
                    let (val, frac, _) = r.number()?;
                    p.days(val, frac, 1)?;
                    next = r.byte();
                }
                match next {
                    0 => return Ok(p),
                    b'T' => date = false,
                    _ => return Err(DtErr::BadFormat),
                }
                continue;
            }
            (false, b'H') => p.time(val, frac, HOUR)?,
            (false, b'M') => p.time(val, frac, MINUTE)?,
            (false, b'S') => p.time(val, frac, SECOND)?,
            // `hhmmss`.
            (false, 0) if width == 6 && !any => {
                p.time(val / 10_000, 0.0, HOUR)?;
                p.time(val / 100 % 100, 0.0, MINUTE)?;
                p.time(val % 100, 0.0, SECOND)?;
                p.fraction(frac, 1)?;
                return Ok(p);
            }
            // `hh:mm:ss`, or as much of it.
            (false, 0 | b':') if !any => {
                p.time(val, frac, HOUR)?;
                let mut next = unit;
                for scale in [MINUTE, SECOND] {
                    if next != b':' {
                        break;
                    }
                    let (val, frac, _) = r.number()?;
                    p.time(val, frac, scale)?;
                    next = r.byte();
                }
                return if next == 0 {
                    Ok(p)
                } else {
                    Err(DtErr::BadFormat)
                };
            }
            _ => return Err(DtErr::BadFormat),
        }
        any = true;
    }
    Ok(p)
}
