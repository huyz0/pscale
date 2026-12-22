//! `ParseDateTime` and the number readers of Postgres's date/time input
//! (`datetime.c`), ported line by line: a string becomes at most 25
//! lowercase fields in a fixed work buffer, with no allocation.

use super::dt_tables;

/// `MAXDATEFIELDS`.
pub(super) const MAX_FIELDS: usize = 25;
/// `MAXDATELEN`.
pub(super) const MAX_DATE_LEN: usize = 128;
/// The largest work buffer, `interval_in`'s.
pub(super) const BUF: usize = 256;

/// A `DTERR_*` code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DtErr {
    BadFormat,
    FieldOverflow,
    MdFieldOverflow,
    TzDispOverflow,
    IntervalOverflow,
    /// `DTERR_BAD_TIMEZONE`; the field is in `Fields`.
    BadTimezone(usize),
    /// `now`, `today`, `yesterday` or `tomorrow` without a clock in `Env`.
    NoClock,
}

/// `DTK_NUMBER`, `DTK_STRING`, `DTK_DATE`, `DTK_TIME`, `DTK_TZ`,
/// `DTK_SPECIAL`: a field's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ftype {
    Number,
    String,
    Date,
    Time,
    Tz,
    Special,
}

/// The fields of one input: lowercase text in `buf`, each `[start, end)`.
pub(super) struct Fields {
    buf: [u8; BUF],
    span: [(u8, u8); MAX_FIELDS],
    ty: [Ftype; MAX_FIELDS],
    pub(super) n: usize,
}

impl Fields {
    pub(super) fn get(&self, i: usize) -> &[u8] {
        let (s, e) = self.span[i];
        &self.buf[usize::from(s)..usize::from(e)]
    }

    pub(super) fn ty(&self, i: usize) -> Ftype {
        self.ty[i]
    }
}

/// `ParseDateTime` with a work buffer of `buflen` bytes (`MAXDATELEN + 1`
/// for `date_in`, `MAXDATELEN + MAXDATEFIELDS` for `timestamp_in`).
pub(super) fn parse(s: &[u8], buflen: usize) -> Result<Fields, DtErr> {
    let mut f = Fields {
        buf: [0; BUF],
        span: [(0, 0); MAX_FIELDS],
        ty: [Ftype::Number; MAX_FIELDS],
        n: 0,
    };
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let (mut cp, mut bp) = (0usize, 0usize);
    // `APPEND_CHAR`: room for the byte and the field's terminator.
    macro_rules! append {
        ($c:expr) => {{
            if bp + 1 >= buflen {
                return Err(DtErr::BadFormat);
            }
            f.buf[bp] = $c;
            bp += 1;
        }};
    }
    while cp < s.len() && at(cp) != 0 {
        let c = at(cp);
        if c.is_ascii_whitespace() || c == 0x0b {
            cp += 1;
            continue;
        }
        if f.n >= MAX_FIELDS {
            return Err(DtErr::BadFormat);
        }
        let start = bp;
        let ty;
        if c.is_ascii_digit() {
            append!(c);
            cp += 1;
            while at(cp).is_ascii_digit() {
                append!(at(cp));
                cp += 1;
            }
            if at(cp) == b':' {
                ty = Ftype::Time;
                append!(b':');
                cp += 1;
                while at(cp).is_ascii_digit() || at(cp) == b':' || at(cp) == b'.' {
                    append!(at(cp));
                    cp += 1;
                }
            } else if matches!(at(cp), b'-' | b'/' | b'.') {
                let delim = at(cp);
                append!(delim);
                cp += 1;
                if at(cp).is_ascii_digit() {
                    let mut t = if delim == b'.' {
                        Ftype::Number
                    } else {
                        Ftype::Date
                    };
                    while at(cp).is_ascii_digit() {
                        append!(at(cp));
                        cp += 1;
                    }
                    // Insist that the delimiters match to get a three-field date.
                    if at(cp) == delim {
                        t = Ftype::Date;
                        append!(delim);
                        cp += 1;
                        while at(cp).is_ascii_digit() || at(cp) == delim {
                            append!(at(cp));
                            cp += 1;
                        }
                    }
                    ty = t;
                } else {
                    ty = Ftype::Date;
                    while at(cp).is_ascii_alphanumeric() || at(cp) == delim {
                        append!(at(cp).to_ascii_lowercase());
                        cp += 1;
                    }
                }
            } else {
                ty = Ftype::Number;
            }
        } else if c == b'.' {
            append!(c);
            cp += 1;
            while at(cp).is_ascii_digit() {
                append!(at(cp));
                cp += 1;
            }
            ty = Ftype::Number;
        } else if c.is_ascii_alphabetic() {
            append!(c.to_ascii_lowercase());
            cp += 1;
            while at(cp).is_ascii_alphabetic() {
                append!(at(cp).to_ascii_lowercase());
                cp += 1;
            }
            // Embedded '-', '/' or '.' make a date; a digit or '+' a time
            // zone name, unless the text so far is a keyword.
            let is_date = match at(cp) {
                b'-' | b'/' | b'.' => true,
                b'+' => dt_tables::special(&f.buf[start..bp]).is_none(),
                d if d.is_ascii_digit() => dt_tables::special(&f.buf[start..bp]).is_none(),
                _ => false,
            };
            if is_date {
                loop {
                    append!(at(cp).to_ascii_lowercase());
                    cp += 1;
                    let n = at(cp);
                    if !(matches!(n, b'+' | b'-' | b'/' | b'_' | b'.' | b':')
                        || n.is_ascii_alphanumeric())
                    {
                        break;
                    }
                }
                ty = Ftype::Date;
            } else {
                ty = Ftype::String;
            }
        } else if c == b'+' || c == b'-' {
            append!(c);
            cp += 1;
            while at(cp).is_ascii_whitespace() || at(cp) == 0x0b {
                cp += 1;
            }
            if at(cp).is_ascii_digit() {
                append!(at(cp));
                cp += 1;
                while at(cp).is_ascii_digit() || matches!(at(cp), b':' | b'.' | b'-') {
                    append!(at(cp));
                    cp += 1;
                }
                ty = Ftype::Tz;
            } else if at(cp).is_ascii_alphabetic() {
                append!(at(cp).to_ascii_lowercase());
                cp += 1;
                while at(cp).is_ascii_alphabetic() {
                    append!(at(cp).to_ascii_lowercase());
                    cp += 1;
                }
                ty = Ftype::Special;
            } else {
                return Err(DtErr::BadFormat);
            }
        } else if c.is_ascii_punctuation() {
            cp += 1;
            continue;
        } else {
            return Err(DtErr::BadFormat);
        }
        f.span[f.n] = (start as u8, bp as u8);
        f.ty[f.n] = ty;
        f.n += 1;
        // The terminator `*bufp++ = '\0'`.
        bp += 1;
    }
    Ok(f)
}

/// `strtol` from the start of `s`: the value, saturated as `long`, and
/// how many bytes it read (0 when no digits).
pub(super) fn strtol(s: &[u8]) -> (i64, usize, bool) {
    let mut i = 0;
    let neg = match s.first() {
        Some(b'-') => {
            i = 1;
            true
        }
        Some(b'+') => {
            i = 1;
            false
        }
        _ => false,
    };
    let from = i;
    let mut v: i64 = 0;
    let mut range = false;
    // As many digits as an `i64` always holds.
    for d in s[i..].iter().take(18).take_while(|d| d.is_ascii_digit()) {
        v = v * 10 + i64::from(d - b'0');
        i += 1;
    }
    if neg {
        v = -v;
    }
    while let Some(d) = s.get(i).filter(|d| d.is_ascii_digit()) {
        let digit = i64::from(d - b'0');
        match v.checked_mul(10).and_then(|x| {
            if neg {
                x.checked_sub(digit)
            } else {
                x.checked_add(digit)
            }
        }) {
            Some(x) => v = x,
            None => {
                range = true;
                v = if neg { i64::MIN } else { i64::MAX };
            }
        }
        i += 1;
    }
    if i == from {
        return (0, 0, false);
    }
    (v, i, range)
}

/// `strtoint`: `strtol` limited to `int`; `Err` on `ERANGE`, else the
/// value and the bytes read.
pub(super) fn strtoint(s: &[u8]) -> Result<(i32, usize), DtErr> {
    let (v, n, range) = strtol(s);
    if range || i32::try_from(v).is_err() {
        return Err(DtErr::FieldOverflow);
    }
    Ok((v as i32, n))
}

/// `atoi`: `strtol` cast to `int`, as glibc does.
pub(super) fn atoi(s: &[u8]) -> i32 {
    strtol(s).0 as i32
}

/// `ParseFraction` then microseconds, `rint(frac * 1e6)`: `s` starts at
/// the point; only digits may follow it.
pub(super) fn fraction_usec(s: &[u8]) -> Result<i32, DtErr> {
    let digits = &s[1..];
    if digits.is_empty() {
        return Ok(0);
    }
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(DtErr::BadFormat);
    }
    Ok((frac_value(s) * 1_000_000.0).round_ties_even() as i32)
}

/// `strtod` of `.digits...`, reading only the leading digits.
pub(super) fn frac_value(s: &[u8]) -> f64 {
    let n = s[1..].iter().take_while(|d| d.is_ascii_digit()).count();
    let mut text = [0u8; MAX_DATE_LEN + 2];
    text[0] = b'0';
    text[1] = b'.';
    let n = n.min(MAX_DATE_LEN);
    text[2..2 + n].copy_from_slice(&s[1..1 + n]);
    std::str::from_utf8(&text[..2 + n])
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0.0)
}

/// `DecodeTimezone`: `+hh[:mm[:ss]]`, `+hhmm`; the offset west, in seconds.
pub(super) fn timezone(s: &[u8]) -> Result<i32, DtErr> {
    let sign = s.first().copied();
    if sign != Some(b'+') && sign != Some(b'-') {
        return Err(DtErr::BadFormat);
    }
    let tz_int = |t: &[u8]| strtoint(t).map_err(|_| DtErr::TzDispOverflow);
    let (mut hr, n) = tz_int(&s[1..])?;
    let mut cp = 1 + n;
    let (mut min, mut sec) = (0, 0);
    if s.get(cp) == Some(&b':') {
        let (m, n) = tz_int(&s[cp + 1..])?;
        min = m;
        cp += 1 + n;
        if s.get(cp) == Some(&b':') {
            let (x, n) = tz_int(&s[cp + 1..])?;
            sec = x;
            cp += 1 + n;
        }
    } else if cp == s.len() && s.len() > 3 {
        min = hr % 100;
        hr /= 100;
    }
    if !(0..=15).contains(&hr) || !(0..60).contains(&min) || !(0..60).contains(&sec) {
        return Err(DtErr::TzDispOverflow);
    }
    let tz = (hr * 60 + min) * 60 + sec;
    let tz = if sign == Some(b'-') { -tz } else { tz };
    if cp != s.len() {
        return Err(DtErr::BadFormat);
    }
    Ok(-tz)
}

/// `+hh` or `+hh:mm` exactly, as `timestamptz` is written: seconds east.
#[inline]
pub(super) fn short_offset(s: &[u8]) -> Option<i32> {
    let two = |t: &[u8]| match t {
        [a @ b'0'..=b'9', b @ b'0'..=b'9'] => Some(i32::from(a - b'0') * 10 + i32::from(b - b'0')),
        _ => None,
    };
    let (sign, hours, mins) = match s {
        [sign, h1, h2] => (sign, two(&[*h1, *h2])?, 0),
        [sign, h1, h2, b':', m1, m2] => (sign, two(&[*h1, *h2])?, two(&[*m1, *m2])?),
        _ => return None,
    };
    let secs = (hours * 60 + mins) * 60;
    match sign {
        _ if hours > 15 || mins > 59 => None,
        b'+' => Some(secs),
        b'-' => Some(-secs),
        _ => None,
    }
}
