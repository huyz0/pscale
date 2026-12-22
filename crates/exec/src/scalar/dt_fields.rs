//! `DecodeDate`, `DecodeNumber`, `DecodeNumberField`, `DecodeTime` and
//! `ValidateDate` of Postgres's date/time input (`datetime.c`), ported line
//! by line; `DecodeDateTime` in `dt_decode.rs` drives them.

use super::dt_parse::{DtErr, MAX_FIELDS, atoi, frac_value, fraction_usec, strtoint, strtol};
use super::dt_tables::{self, DATE_M, Kind, TIME_M};

/// `struct pg_tm` with `fsec`, as `DecodeDateTime` fills it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Tm {
    pub year: i32,
    pub mon: i32,
    pub mday: i32,
    pub hour: i32,
    pub min: i32,
    pub sec: i32,
    pub yday: i32,
    pub fsec: i32,
}

const fn bit(k: Kind) -> u32 {
    1 << (k as u32)
}
const YEAR: u32 = bit(Kind::Year);
const MONTH: u32 = bit(Kind::Month);
const DAY: u32 = bit(Kind::Day);
const DOY: u32 = bit(Kind::Doy);
const TZ: u32 = bit(Kind::Tz);

/// `DateOrder`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DateOrder {
    /// `MDY`, the default.
    #[default]
    Mdy,
    /// `DMY`.
    Dmy,
    /// `YMD`.
    Ymd,
}

/// What a decoder found: its mask bits, and whether a year field was two
/// digits or fewer.
pub(super) struct Cx {
    pub order: DateOrder,
    pub is2digits: bool,
}

/// `date2j`: the Julian day of a proleptic Gregorian date.
pub(super) fn date2j(year: i32, month: i32, day: i32) -> i32 {
    let (month, year) = if month > 2 {
        (month.wrapping_add(1), year.wrapping_add(4800))
    } else {
        (month.wrapping_add(13), year.wrapping_add(4799))
    };
    let century = year / 100;
    let mut julian = year.wrapping_mul(365).wrapping_sub(32167);
    julian = julian.wrapping_add(year / 4 - century + century / 4);
    julian.wrapping_add((7834i32.wrapping_mul(month) / 256).wrapping_add(day))
}

/// `j2date`.
pub(super) fn j2date(jd: i32) -> (i32, i32, i32) {
    let mut julian = jd as u32;
    julian = julian.wrapping_add(32044);
    let mut quad = julian / 146_097;
    let extra = (julian.wrapping_sub(quad * 146_097))
        .wrapping_mul(4)
        .wrapping_add(3);
    julian = julian.wrapping_add(60 + quad * 3 + extra / 146_097);
    quad = julian / 1461;
    julian -= quad * 1461;
    let mut y = (julian * 4 / 1461) as i32;
    julian = if y != 0 {
        (julian + 305) % 365
    } else {
        (julian + 306) % 366
    } + 123;
    y += (quad * 4) as i32;
    let year = y - 4800;
    let quad = julian * 2141 / 65536;
    let day = (julian - 7834 * quad / 256) as i32;
    let month = ((quad + 10) % 12 + 1) as i32;
    (year, month, day)
}

fn isleap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// `day_tab`.
pub(super) fn days_in(year: i32, mon: i32) -> i32 {
    match mon {
        2 if isleap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `DecodeDate`: a field with delimiters, text month allowed.
pub(super) fn decode_date(
    s: &[u8],
    mut fmask: u32,
    tm: &mut Tm,
    cx: &mut Cx,
) -> Result<u32, DtErr> {
    let mut tmask = 0;
    let mut fields: [(usize, usize); MAX_FIELDS] = [(0, 0); MAX_FIELDS];
    let mut nf = 0;
    let mut i = 0;
    while i < s.len() && nf < MAX_FIELDS {
        while i < s.len() && !s[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if i == s.len() {
            return Err(DtErr::BadFormat);
        }
        let start = i;
        if s[i].is_ascii_digit() {
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
        } else {
            while i < s.len() && s[i].is_ascii_alphabetic() {
                i += 1;
            }
        }
        fields[nf] = (start, i);
        nf += 1;
        // The byte after the field is overwritten by its terminator.
        if i < s.len() {
            i += 1;
        }
    }
    let mut text_month = false;
    let mut done = [false; MAX_FIELDS];
    for (k, &(a, b)) in fields[..nf].iter().enumerate() {
        if s[a].is_ascii_alphabetic() {
            match dt_tables::special(&s[a..b]) {
                Some((Kind::IgnoreDtf, _)) => continue,
                Some((Kind::Month, v)) => {
                    tm.mon = v;
                    text_month = true;
                }
                _ => return Err(DtErr::BadFormat),
            }
            if fmask & MONTH != 0 {
                return Err(DtErr::BadFormat);
            }
            fmask |= MONTH;
            tmask |= MONTH;
            done[k] = true;
        }
    }
    for (k, &(a, b)) in fields[..nf].iter().enumerate() {
        if done[k] {
            continue;
        }
        if b == a {
            return Err(DtErr::BadFormat);
        }
        let dmask = decode_number(&s[a..b], text_month, fmask, tm, cx)?;
        if fmask & dmask != 0 {
            return Err(DtErr::BadFormat);
        }
        fmask |= dmask;
        tmask |= dmask;
    }
    if fmask & !(DOY | TZ) != DATE_M {
        return Err(DtErr::BadFormat);
    }
    Ok(tmask)
}

/// `ValidateDate`.
pub(super) fn validate_date(
    fmask: u32,
    isjulian: bool,
    is2digits: bool,
    bc: bool,
    tm: &mut Tm,
) -> Result<(), DtErr> {
    if fmask & YEAR != 0 {
        if isjulian {
        } else if bc {
            if tm.year <= 0 {
                return Err(DtErr::FieldOverflow);
            }
            tm.year = -(tm.year - 1);
        } else if is2digits {
            if tm.year < 0 {
                return Err(DtErr::FieldOverflow);
            }
            if tm.year < 70 {
                tm.year += 2000;
            } else if tm.year < 100 {
                tm.year += 1900;
            }
        } else if tm.year <= 0 {
            return Err(DtErr::FieldOverflow);
        }
    }
    if fmask & DOY != 0 {
        (tm.year, tm.mon, tm.mday) =
            j2date(date2j(tm.year, 1, 1).wrapping_add(tm.yday).wrapping_sub(1));
    }
    if fmask & MONTH != 0 && !(1..=12).contains(&tm.mon) {
        return Err(DtErr::MdFieldOverflow);
    }
    if fmask & DAY != 0 && !(1..=31).contains(&tm.mday) {
        return Err(DtErr::MdFieldOverflow);
    }
    if fmask & DATE_M == DATE_M && tm.mday > days_in(tm.year, tm.mon) {
        return Err(DtErr::FieldOverflow);
    }
    Ok(())
}

/// A time of day, or an interval's hours, as `DecodeTimeCommon` reads it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Clocked {
    pub hour: i64,
    pub min: i32,
    pub sec: i32,
    pub fsec: i32,
}

/// `DecodeTimeCommon`: `hh:mm[:ss[.frac]]` or `mm:ss.frac`; two fields
/// are `mm:ss` too when `minutes_first` (`interval minute to second`).
pub(super) fn decode_clock(s: &[u8], minutes_first: bool) -> Result<Clocked, DtErr> {
    let (hour, n, range) = strtol(s);
    if range {
        return Err(DtErr::FieldOverflow);
    }
    let mut cp = n;
    if s.get(cp) != Some(&b':') {
        return Err(DtErr::BadFormat);
    }
    let (min, n) = strtoint(&s[cp + 1..])?;
    cp += 1 + n;
    let mut t = Clocked {
        hour,
        min,
        ..Clocked::default()
    };
    let mut shift = false;
    match s.get(cp) {
        None => shift = minutes_first,
        Some(b'.') => {
            // mm:ss.sss is always minutes to seconds.
            t.fsec = fraction_usec(&s[cp..])?;
            shift = true;
        }
        Some(b':') => {
            let (sec, n) = strtoint(&s[cp + 1..])?;
            t.sec = sec;
            cp += 1 + n;
            match s.get(cp) {
                None => {}
                Some(b'.') => t.fsec = fraction_usec(&s[cp..])?,
                Some(_) => return Err(DtErr::BadFormat),
            }
        }
        Some(_) => return Err(DtErr::BadFormat),
    }
    if shift {
        t.sec = t.min;
        t.min = i32::try_from(t.hour).map_err(|_| DtErr::FieldOverflow)?;
        t.hour = 0;
    }
    if t.hour < 0
        || !(0..60).contains(&t.min)
        || !(0..=60).contains(&t.sec)
        || !(0..=1_000_000).contains(&t.fsec)
    {
        return Err(DtErr::FieldOverflow);
    }
    Ok(t)
}

/// `DecodeTime`.
pub(super) fn decode_time(s: &[u8], tm: &mut Tm) -> Result<u32, DtErr> {
    let t = decode_clock(s, false)?;
    tm.hour = i32::try_from(t.hour).map_err(|_| DtErr::FieldOverflow)?;
    (tm.min, tm.sec, tm.fsec) = (t.min, t.sec, t.fsec);
    Ok(TIME_M)
}

/// `DecodeNumber`: a plain number placed by what came before it.
pub(super) fn decode_number(
    s: &[u8],
    text_month: bool,
    fmask: u32,
    tm: &mut Tm,
    cx: &mut Cx,
) -> Result<u32, DtErr> {
    let flen = s.len();
    let (val, n) = strtoint(s)?;
    if n == 0 {
        return Err(DtErr::BadFormat);
    }
    match s.get(n) {
        Some(b'.') => {
            // Over two digits before the point: a date or run-together time.
            if n > 2 {
                return decode_number_field(s, fmask | DATE_M, tm, cx);
            }
            tm.fsec = fraction_usec(&s[n..])?;
        }
        None => {}
        Some(_) => return Err(DtErr::BadFormat),
    }
    if flen == 3 && fmask & DATE_M == YEAR && (1..=366).contains(&val) {
        tm.yday = val;
        return Ok(DOY | MONTH | DAY);
    }
    let tmask = match fmask & DATE_M {
        0 => {
            if flen >= 3 || cx.order == DateOrder::Ymd {
                tm.year = val;
                YEAR
            } else if cx.order == DateOrder::Dmy {
                tm.mday = val;
                DAY
            } else {
                tm.mon = val;
                MONTH
            }
        }
        YEAR => {
            tm.mon = val;
            MONTH
        }
        MONTH if text_month && (flen >= 3 || cx.order == DateOrder::Ymd) => {
            tm.year = val;
            YEAR
        }
        MONTH => {
            tm.mday = val;
            DAY
        }
        m if m == YEAR | MONTH => {
            if text_month && flen >= 3 && cx.is2digits {
                // The first numeric field was a day after all.
                tm.mday = tm.year;
                tm.year = val;
                cx.is2digits = false;
            } else {
                tm.mday = val;
            }
            DAY
        }
        DAY => {
            tm.mon = val;
            MONTH
        }
        m if m == MONTH | DAY => {
            tm.year = val;
            YEAR
        }
        DATE_M => return decode_number_field(s, fmask, tm, cx),
        _ => return Err(DtErr::BadFormat),
    };
    if tmask == YEAR {
        cx.is2digits = flen <= 2;
    }
    Ok(tmask)
}

/// `DecodeNumberField`: run-together `yyyymmdd`, `yymmdd`, `hhmmss`,
/// `hhmm`, with a fraction. Returns the mask of what it set.
pub(super) fn decode_number_field(
    s: &[u8],
    fmask: u32,
    tm: &mut Tm,
    cx: &mut Cx,
) -> Result<u32, DtErr> {
    let mut s = s;
    if let Some(p) = s.iter().position(|&c| c == b'.') {
        tm.fsec = if p + 1 == s.len() {
            0
        } else {
            (frac_value(&s[p..]) * 1_000_000.0).round_ties_even() as i32
        };
        s = &s[..p];
    } else if fmask & DATE_M != DATE_M && s.len() >= 6 {
        let len = s.len();
        tm.mday = atoi(&s[len - 2..]);
        tm.mon = atoi(&s[len - 4..len - 2]);
        tm.year = atoi(&s[..len - 4]);
        if len - 4 == 2 {
            cx.is2digits = true;
        }
        return Ok(DATE_M);
    }
    if fmask & TIME_M != TIME_M {
        if s.len() == 6 {
            tm.sec = atoi(&s[4..]);
            tm.min = atoi(&s[2..4]);
            tm.hour = atoi(&s[..2]);
            return Ok(TIME_M);
        } else if s.len() == 4 {
            tm.sec = 0;
            tm.min = atoi(&s[2..]);
            tm.hour = atoi(&s[..2]);
            return Ok(TIME_M);
        }
    }
    Err(DtErr::BadFormat)
}
