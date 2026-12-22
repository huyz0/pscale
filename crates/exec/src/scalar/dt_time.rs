//! `DecodeTimeOnly` of Postgres's date/time input (`datetime.c`), ported
//! line by line for the input of `time` and `timetz`, which accept a date
//! too: it tells which offset a zone has.

use super::dt_decode::{Decoded, Dtype, dt2time, time_overflows};
use super::dt_fields::{
    Cx, DateOrder, Tm, decode_date, decode_number, decode_number_field, decode_time, j2date,
    validate_date,
};
use super::dt_parse::{DtErr, Fields, Ftype, frac_value, strtoint, timezone};
use super::dt_tables::{
    self, AM, BC, DATE_M, DTK_JULIAN, DTK_NOW, DTK_TIME, DTK_ZULU, HR24, Kind, PM, TIME_M,
};
use super::dt_zone::{Clock, Place};
use super::tz::Zone;

const USECS_PER_DAY: i64 = super::dt_decode::USECS_PER_DAY;
const TZ: u32 = 1 << (Kind::Tz as u32);
const DTZ: u32 = 1 << (Kind::Dtz as u32);
const DTZMOD: u32 = 1 << (Kind::Dtzmod as u32);

/// The words, dates and zones seen so far.
struct Reading {
    fmask: u32,
    /// The unit the next number has (`ptype`).
    unit: i32,
    meridian: i32,
    julian: bool,
    bc: bool,
    tm: Tm,
    place: Place,
    cx: Cx,
}

/// `DecodeTimeOnly` with a time zone accepted (`tzp != NULL`). The date is
/// the input's, or today's in the session's zone if a zone needs one.
pub(super) fn decode_time_only(
    f: &Fields,
    order: DateOrder,
    clock: Clock<'_>,
) -> Result<Decoded, DtErr> {
    let mut r = Reading {
        fmask: 0,
        unit: 0,
        meridian: HR24,
        julian: false,
        bc: false,
        tm: Tm::default(),
        place: Place::default(),
        cx: Cx {
            order,
            is2digits: false,
        },
    };
    for i in 0..f.n {
        let Some(tmask) = r.field(f, i, clock)? else {
            continue;
        };
        if tmask & r.fmask != 0 {
            return Err(DtErr::BadFormat);
        }
        r.fmask |= tmask;
    }
    r.finish()
}

impl Reading {
    /// Reads field `i`; the mask of what it set, `None` for a filler.
    fn field(&mut self, f: &Fields, i: usize, clock: Clock<'_>) -> Result<Option<u32>, DtErr> {
        let field = f.get(i);
        let last = f.ty(f.n - 1);
        let (tm, cx) = (&mut self.tm, &mut self.cx);
        Ok(Some(match f.ty(i) {
            // Under limited circumstances, a date.
            Ftype::Date
                if i == 0 && f.n >= 2 && (last == Ftype::Date || f.ty(1) == Ftype::Time) =>
            {
                decode_date(field, self.fmask, tm, cx)?
            }
            Ftype::Date if field[0].is_ascii_digit() => {
                // A run-together time with a zone behind it.
                if self.fmask & TIME_M == TIME_M {
                    return Err(DtErr::BadFormat);
                }
                let cp = field.iter().position(|&c| c == b'-');
                let cp = cp.ok_or(DtErr::BadFormat)?;
                self.place.west = timezone(&field[cp..])?;
                decode_number_field(&field[..cp], self.fmask | DATE_M, tm, cx)? | TZ
            }
            Ftype::Date => {
                self.place.named = Some(Zone::named(field).ok_or(DtErr::BadTimezone(i))?);
                TZ
            }
            Ftype::Time => {
                if !matches!(self.unit, 0 | DTK_TIME) {
                    return Err(DtErr::BadFormat);
                }
                self.unit = 0;
                decode_time(field, tm)?
            }
            Ftype::Tz => {
                self.place.west = timezone(field)?;
                TZ
            }
            Ftype::Number if self.unit != 0 => self.labelled(field)?,
            Ftype::Number => {
                let point = field.iter().position(|&c| c == b'.');
                match point {
                    Some(_) if i == 0 && f.n >= 2 && last == Ftype::Date => {
                        decode_date(field, self.fmask, tm, cx)?
                    }
                    Some(p) if p <= 2 => return Err(DtErr::BadFormat),
                    None if field.len() <= 4 => {
                        decode_number(field, false, self.fmask | DATE_M, tm, cx)?
                    }
                    _ => decode_number_field(field, self.fmask | DATE_M, tm, cx)?,
                }
            }
            Ftype::String | Ftype::Special => return self.word(field, i, clock),
        }))
    }

    /// A number whose unit the field before it named.
    fn labelled(&mut self, field: &[u8]) -> Result<u32, DtErr> {
        let (value, n) = strtoint(field)?;
        let rest = &field[n..];
        if !rest.is_empty() && rest[0] != b'.' {
            return Err(DtErr::BadFormat);
        }
        let tm = &mut self.tm;
        let mut tmask = DATE_M;
        match std::mem::take(&mut self.unit) {
            DTK_JULIAN => {
                if value < 0 {
                    return Err(DtErr::FieldOverflow);
                }
                (tm.year, tm.mon, tm.mday) = j2date(value);
                self.julian = true;
                if !rest.is_empty() {
                    if !rest[1..].iter().all(u8::is_ascii_digit) {
                        return Err(DtErr::BadFormat);
                    }
                    let frac = if rest.len() == 1 {
                        0.0
                    } else {
                        frac_value(rest)
                    };
                    dt2time((frac * USECS_PER_DAY as f64) as i64, tm);
                    tmask |= TIME_M;
                }
            }
            DTK_TIME => {
                tmask = decode_number_field(field, self.fmask | DATE_M, tm, &mut self.cx)?;
                if tmask != TIME_M {
                    return Err(DtErr::BadFormat);
                }
            }
            _ => return Err(DtErr::BadFormat),
        }
        Ok(tmask)
    }

    /// A keyword or the name of a zone.
    fn word(&mut self, field: &[u8], i: usize, clock: Clock<'_>) -> Result<Option<u32>, DtErr> {
        let found = match dt_tables::abbrev(field) {
            Some(a) => Some(self.place.abbreviated(a, i)),
            None => dt_tables::special(field),
        };
        let Some((kind, val)) = found else {
            // Before giving up, an all-alpha zone name.
            self.place.named = Some(Zone::named(field).ok_or(DtErr::BadFormat)?);
            return Ok(Some(TZ));
        };
        let mut tmask = kind.bit();
        match kind {
            Kind::IgnoreDtf => return Ok(None),
            Kind::Reserv if val == DTK_NOW => {
                tmask = TIME_M;
                let (now, _) = clock.local()?;
                dt2time(now.rem_euclid(USECS_PER_DAY), &mut self.tm);
            }
            Kind::Reserv if val == DTK_ZULU => {
                tmask = TIME_M | TZ;
                (self.tm.hour, self.tm.min, self.tm.sec) = (0, 0, 0);
            }
            Kind::Dtzmod => {
                tmask |= DTZ;
                self.place.west -= val;
            }
            Kind::Tz | Kind::Dtz | Kind::Dyntz => tmask |= TZ,
            Kind::Ampm => self.meridian = val,
            Kind::Adbc => self.bc = val == BC,
            Kind::Units | Kind::Isotime if self.unit == 0 => {
                tmask = 0;
                self.unit = val;
            }
            _ => return Err(DtErr::BadFormat),
        }
        Ok(Some(tmask))
    }

    /// The checks once every field is read, and the date a zone needs.
    fn finish(mut self) -> Result<Decoded, DtErr> {
        let (fmask, tm, place) = (self.fmask, &mut self.tm, &mut self.place);
        if self.unit != 0 {
            return Err(DtErr::BadFormat);
        }
        validate_date(fmask, self.julian, self.cx.is2digits, self.bc, tm)?;
        if self.meridian != HR24 && tm.hour > 12 {
            return Err(DtErr::FieldOverflow);
        }
        if self.meridian == AM && tm.hour == 12 {
            tm.hour = 0;
        } else if self.meridian == PM && tm.hour != 12 {
            tm.hour += 12;
        }
        if time_overflows(tm) {
            return Err(DtErr::FieldOverflow);
        }
        if fmask & TIME_M != TIME_M {
            return Err(DtErr::BadFormat);
        }
        place.given = fmask & TZ != 0;
        if place.named.is_some() || place.dynamic.is_some() || !place.given {
            if fmask & DTZMOD != 0 {
                return Err(DtErr::BadFormat);
            }
            // A zone that never changes needs no date.
            if let Some(west) = place.named.as_ref().and_then(Zone::constant) {
                (place.named, place.west) = (None, -west);
            } else if fmask & DATE_M != DATE_M {
                // Today stands for no date at all, but not beside the full
                // name of a zone.
                if place.named.is_some() || fmask & DATE_M != 0 {
                    return Err(DtErr::BadFormat);
                }
                place.today = true;
            }
        }
        Ok(Decoded {
            dtype: Dtype::Date,
            tm: *tm,
            place: std::mem::take(place),
        })
    }
}
