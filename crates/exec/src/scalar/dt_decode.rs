//! `DecodeDateTime` of Postgres's date/time input (`datetime.c`), ported
//! line by line for the input of `date`, `timestamp` and `timestamptz`.
//! Which offset a time zone in the input stands for is left to those who
//! want it (`dt_zone.rs`): `date` and `timestamp` ignore it.

use super::dt_fields::{
    Cx, DateOrder, Tm, decode_date, decode_number, decode_number_field, decode_time, j2date,
    validate_date,
};
use super::dt_parse::{DtErr, Fields, Ftype, frac_value, strtoint, timezone};
use super::dt_tables::{
    self, AM, BC, DATE_M, DTK_EARLY, DTK_EPOCH, DTK_JULIAN, DTK_LATE, DTK_NOW, DTK_TIME, DTK_TODAY,
    DTK_TOMORROW, DTK_YESTERDAY, DTK_ZULU, HR24, Kind, PM, TIME_M,
};
use super::dt_zone::{Clock, Place, set_day};
use super::tz::Zone;

/// What the input names: a date (in `Tm`), `epoch`, `infinity` or
/// `-infinity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dtype {
    Date,
    Epoch,
    Late,
    Early,
}

/// Microseconds per day.
pub(super) const USECS_PER_DAY: i64 = 86_400_000_000;
/// `POSTGRES_EPOCH_JDATE`.
pub(super) const EPOCH_JD: i32 = 2_451_545;

const TZ: u32 = 1 << (Kind::Tz as u32);
const DTZ: u32 = 1 << (Kind::Dtz as u32);
const DTZMOD: u32 = 1 << (Kind::Dtzmod as u32);
const MONTH: u32 = 1 << (Kind::Month as u32);
const DAY: u32 = 1 << (Kind::Day as u32);

/// `time_overflows`.
pub(super) fn time_overflows(tm: &Tm) -> bool {
    !(0..=24).contains(&tm.hour)
        || !(0..60).contains(&tm.min)
        || !(0..=60).contains(&tm.sec)
        || !(0..=1_000_000).contains(&tm.fsec)
        || ((i64::from(tm.hour) * 60 + i64::from(tm.min)) * 60 + i64::from(tm.sec)) * 1_000_000
            + i64::from(tm.fsec)
            > USECS_PER_DAY
}

/// `dt2time`: a time of day in microseconds.
pub(super) fn dt2time(t: i64, tm: &mut Tm) {
    tm.hour = (t / 3_600_000_000) as i32;
    let t = t - i64::from(tm.hour) * 3_600_000_000;
    tm.min = (t / 60_000_000) as i32;
    let t = t - i64::from(tm.min) * 60_000_000;
    tm.sec = (t / 1_000_000) as i32;
    tm.fsec = (t - i64::from(tm.sec) * 1_000_000) as i32;
}

/// What `DecodeDateTime` makes of an input.
pub(super) struct Decoded {
    pub dtype: Dtype,
    pub tm: Tm,
    pub place: Place,
}

/// `DecodeDateTime` with a time zone accepted (`tzp != NULL`).
pub(super) fn decode(f: &Fields, order: DateOrder, clock: Clock<'_>) -> Result<Decoded, DtErr> {
    let mut fmask = 0u32;
    let mut ptype = 0i32;
    let mut mer = HR24;
    let mut text_month = false;
    let mut isjulian = false;
    let mut bc = false;
    let mut place = Place::default();
    let mut dtype = Dtype::Date;
    let mut tm = Tm::default();
    let mut cx = Cx {
        order,
        is2digits: false,
    };
    for i in 0..f.n {
        let field = f.get(i);
        let mut tmask;
        match f.ty(i) {
            Ftype::Date if ptype == DTK_JULIAN => {
                let (jday, n) = strtoint(field)?;
                if jday < 0 {
                    return Err(DtErr::FieldOverflow);
                }
                (tm.year, tm.mon, tm.mday) = j2date(jday);
                isjulian = true;
                place.west = timezone(&field[n..])?;
                tmask = DATE_M | TIME_M | TZ;
                ptype = 0;
            }
            Ftype::Date if ptype != 0 || fmask & (MONTH | DAY) == MONTH | DAY => {
                // A zone name with punctuation, or a run-together time
                // with a trailing zone (`hhmmss-zz`).
                if field[0].is_ascii_digit() || ptype != 0 {
                    if ptype != 0 {
                        if ptype != DTK_TIME {
                            return Err(DtErr::BadFormat);
                        }
                        ptype = 0;
                    }
                    if fmask & TIME_M == TIME_M {
                        return Err(DtErr::BadFormat);
                    }
                    let cp = field
                        .iter()
                        .position(|&c| c == b'-')
                        .ok_or(DtErr::BadFormat)?;
                    place.west = timezone(&field[cp..])?;
                    tmask = decode_number_field(&field[..cp], fmask, &mut tm, &mut cx)? | TZ;
                } else {
                    place.named = Some(Zone::named(field).ok_or(DtErr::BadTimezone(i))?);
                    tmask = TZ;
                }
            }
            Ftype::Date => tmask = decode_date(field, fmask, &mut tm, &mut cx)?,
            Ftype::Time => {
                if ptype != 0 {
                    if ptype != DTK_TIME {
                        return Err(DtErr::BadFormat);
                    }
                    ptype = 0;
                }
                tmask = decode_time(field, &mut tm)?;
                if time_overflows(&tm) {
                    return Err(DtErr::FieldOverflow);
                }
            }
            Ftype::Tz => {
                place.west = timezone(field)?;
                tmask = TZ;
            }
            Ftype::Number if ptype != 0 => {
                let (value, n) = strtoint(field)?;
                let rest = &field[n..];
                if !rest.is_empty() && rest[0] != b'.' {
                    return Err(DtErr::BadFormat);
                }
                match ptype {
                    DTK_JULIAN => {
                        if value < 0 {
                            return Err(DtErr::FieldOverflow);
                        }
                        tmask = DATE_M;
                        (tm.year, tm.mon, tm.mday) = j2date(value);
                        isjulian = true;
                        if !rest.is_empty() {
                            if !rest[1..].iter().all(u8::is_ascii_digit) {
                                return Err(DtErr::BadFormat);
                            }
                            let frac = if rest.len() == 1 {
                                0.0
                            } else {
                                frac_value(rest)
                            };
                            dt2time((frac * USECS_PER_DAY as f64) as i64, &mut tm);
                            tmask |= TIME_M;
                        }
                    }
                    DTK_TIME => {
                        tmask = decode_number_field(field, fmask | DATE_M, &mut tm, &mut cx)?;
                        if tmask != TIME_M {
                            return Err(DtErr::BadFormat);
                        }
                    }
                    _ => return Err(DtErr::BadFormat),
                }
                ptype = 0;
                dtype = Dtype::Date;
            }
            Ftype::Number => {
                let flen = field.len();
                let point = field.iter().position(|&c| c == b'.');
                tmask = match point {
                    Some(_) if fmask & DATE_M == 0 => decode_date(field, fmask, &mut tm, &mut cx)?,
                    Some(p) if p > 2 => decode_number_field(field, fmask, &mut tm, &mut cx)?,
                    _ if flen >= 6 && (fmask & DATE_M == 0 || fmask & TIME_M == 0) => {
                        decode_number_field(field, fmask, &mut tm, &mut cx)?
                    }
                    _ => decode_number(field, text_month, fmask, &mut tm, &mut cx)?,
                };
            }
            Ftype::String | Ftype::Special => {
                let found = match dt_tables::abbrev(field) {
                    Some(a) => Some(place.abbreviated(a, i)),
                    None => dt_tables::special(field),
                };
                let Some((kind, val)) = found else {
                    // Before giving up, an all-alpha zone name.
                    place.named = Some(Zone::named(field).ok_or(DtErr::BadFormat)?);
                    if TZ & fmask != 0 {
                        return Err(DtErr::BadFormat);
                    }
                    fmask |= TZ;
                    continue;
                };
                if kind == Kind::IgnoreDtf {
                    continue;
                }
                tmask = kind.bit();
                match kind {
                    Kind::Reserv => match val {
                        DTK_NOW => {
                            tmask = DATE_M | TIME_M | TZ;
                            dtype = Dtype::Date;
                            let (now, west) = clock.local()?;
                            set_day(now, 0, &mut tm);
                            dt2time(now.rem_euclid(USECS_PER_DAY), &mut tm);
                            place.west = west;
                        }
                        DTK_YESTERDAY | DTK_TODAY | DTK_TOMORROW => {
                            tmask = DATE_M;
                            dtype = Dtype::Date;
                            set_day(clock.local()?.0, val - DTK_TODAY, &mut tm);
                        }
                        DTK_ZULU => {
                            tmask = TIME_M | TZ;
                            dtype = Dtype::Date;
                            (tm.hour, tm.min, tm.sec) = (0, 0, 0);
                            place.west = 0;
                        }
                        _ => {
                            tmask = DATE_M | TIME_M | TZ;
                            dtype = match val {
                                DTK_EPOCH => Dtype::Epoch,
                                DTK_LATE => Dtype::Late,
                                _ => {
                                    debug_assert_eq!(val, DTK_EARLY);
                                    Dtype::Early
                                }
                            };
                        }
                    },
                    Kind::Month => {
                        // A numeric month before it was the day.
                        if fmask & MONTH != 0
                            && !text_month
                            && fmask & DAY == 0
                            && (1..=31).contains(&tm.mon)
                        {
                            tm.mday = tm.mon;
                            tmask = DAY;
                        }
                        text_month = true;
                        tm.mon = val;
                    }
                    Kind::Dtzmod => {
                        tmask |= DTZ;
                        place.west -= val;
                    }
                    Kind::Tz | Kind::Dtz | Kind::Dyntz => tmask |= TZ,
                    Kind::Ampm => mer = val,
                    Kind::Adbc => bc = val == BC,
                    Kind::Dow => {}
                    Kind::Units => {
                        tmask = 0;
                        if ptype != 0 {
                            return Err(DtErr::BadFormat);
                        }
                        ptype = val;
                    }
                    Kind::Isotime => {
                        tmask = 0;
                        if fmask & DATE_M != DATE_M || ptype != 0 {
                            return Err(DtErr::BadFormat);
                        }
                        ptype = val;
                    }
                    _ => return Err(DtErr::BadFormat),
                }
            }
        }
        if tmask & fmask != 0 {
            return Err(DtErr::BadFormat);
        }
        fmask |= tmask;
    }
    if ptype != 0 {
        return Err(DtErr::BadFormat);
    }
    if dtype == Dtype::Date {
        validate_date(fmask, isjulian, cx.is2digits, bc, &mut tm)?;
        if mer != HR24 && tm.hour > 12 {
            return Err(DtErr::FieldOverflow);
        }
        if mer == AM && tm.hour == 12 {
            tm.hour = 0;
        } else if mer == PM && tm.hour != 12 {
            tm.hour += 12;
        }
        // A time alone, or too little: `DecodeDateTime` returns 1 or
        // `DTERR_BAD_FORMAT`, both a format error to `date_in`.
        if fmask & DATE_M != DATE_M {
            return Err(DtErr::BadFormat);
        }
        // A daylight-saving modifier needs a fixed zone abbreviation.
        if fmask & DTZMOD != 0
            && (place.named.is_some() || place.dynamic.is_some() || fmask & TZ == 0)
        {
            return Err(DtErr::BadFormat);
        }
    }
    place.given = fmask & TZ != 0;
    Ok(Decoded { dtype, tm, place })
}
