//! `date` and timestamp output in every `DateStyle` (`EncodeDateOnly` and
//! `EncodeDateTime` of Postgres's `datetime.c`).

use super::datetime::{
    DATE_INFINITY, DATE_NEG_INFINITY, DateOrder, TS_INFINITY, TS_NEG_INFINITY, USECS_PER_DAY,
    civil_from_days,
};

/// `DateStyle`'s output style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DateOutput {
    /// `ISO`: `1999-01-08 04:05:06`, the default.
    #[default]
    Iso,
    /// `Postgres`: `Fri Jan 08 04:05:06 1999`; dates `01-08-1999`.
    Postgres,
    /// `SQL`: `01/08/1999 04:05:06`.
    Sql,
    /// `German`: `08.01.1999 04:05:06`.
    German,
    /// XML Schema's, `1999-01-08T04:05:06+00:00`, which no setting names: how
    /// JSON has them.
    Xsd,
}

/// The `DateStyle` setting: output style and the field order input reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DateStyle {
    /// How dates and timestamps are written.
    pub output: DateOutput,
    /// How ambiguous numeric dates are read, and the SQL and Postgres
    /// styles' day/month order.
    pub order: DateOrder,
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `00` to `99`.
const PAIRS: &str = "0001020304050607080910111213141516171819\
                     2021222324252627282930313233343536373839\
                     4041424344454647484950515253545556575859\
                     6061626364656667686970717273747576777879\
                     8081828384858687888990919293949596979899";

/// The last two digits of `v`.
#[inline]
pub(super) fn push2(out: &mut String, v: u32) {
    let at = (v % 100) as usize * 2;
    out.push_str(&PAIRS[at..at + 2]);
}

/// `v` in digits.
#[inline]
pub(super) fn push_number(out: &mut String, v: u64) {
    if v < 10 {
        out.push(char::from(b'0' + v as u8));
        return;
    }
    if v >= 100 {
        push_number(out, v / 100);
    }
    push2(out, (v % 100) as u32);
}

/// `pg_ultostr_zeropad(year, 4)` of a year as written (BC counted from 1).
fn push_year(out: &mut String, y: i64) {
    let year = (if y <= 0 { 1 - y } else { y }) as u64;
    if year < 10_000 {
        push2(out, (year / 100) as u32);
        push2(out, year as u32);
    } else {
        push_number(out, year);
    }
}

/// The day and month in the order `DateOrder` writes them, `sep` between.
fn push_md(out: &mut String, style: DateStyle, m: u32, d: u32, sep: char) {
    let (a, b) = if style.order == DateOrder::Dmy {
        (d, m)
    } else {
        (m, d)
    };
    push2(out, a);
    out.push(sep);
    push2(out, b);
}

/// `EncodeDateOnly`'s date part, without ` BC`.
fn push_date(out: &mut String, style: DateStyle, y: i64, m: u32, d: u32) {
    match style.output {
        DateOutput::Iso | DateOutput::Xsd => {
            push_year(out, y);
            out.push('-');
            push2(out, m);
            out.push('-');
            push2(out, d);
        }
        DateOutput::Sql => {
            push_md(out, style, m, d, '/');
            out.push('/');
            push_year(out, y);
        }
        DateOutput::German => {
            push2(out, d);
            out.push('.');
            push2(out, m);
            out.push('.');
            push_year(out, y);
        }
        DateOutput::Postgres => {
            push_md(out, style, m, d, '-');
            out.push('-');
            push_year(out, y);
        }
    }
}

/// `date_out`: `EncodeSpecialDate` or `EncodeDateOnly` in `style`.
pub fn format_date(days: i32, style: DateStyle, out: &mut String) {
    match days {
        DATE_INFINITY => out.push_str("infinity"),
        DATE_NEG_INFINITY => out.push_str("-infinity"),
        _ => {
            let (y, m, d) = civil_from_days(i64::from(days));
            push_date(out, style, y, m, d);
            if y <= 0 {
                out.push_str(" BC");
            }
        }
    }
}

/// `AppendTimestampSeconds`: two digits, then up to six fraction digits
/// without trailing zeros.
pub(super) fn push_seconds(out: &mut String, secs: u32, frac: i64) {
    push2(out, secs);
    if frac != 0 {
        let frac = frac as u32;
        out.push('.');
        push2(out, frac / 10_000);
        push2(out, frac / 100);
        push2(out, frac);
        let zeros = out.bytes().rev().take_while(|&c| c == b'0').count();
        out.truncate(out.len() - zeros);
    }
}

/// `timestamp_out`: `EncodeSpecialTimestamp` or `EncodeDateTime` in
/// `style`, without a time zone.
pub fn format_timestamp(us: i64, style: DateStyle, out: &mut String) {
    match us {
        TS_INFINITY => return out.push_str("infinity"),
        TS_NEG_INFINITY => return out.push_str("-infinity"),
        _ => {}
    }
    format_local(us, style, out, |_| {});
}

/// The day and the time of day as C's `asctime` has them, but to the
/// microsecond.
pub(super) fn push_clock(us: i64, out: &mut String) {
    let whole = us - us.rem_euclid(1_000_000);
    let style = DateStyle {
        output: DateOutput::Postgres,
        order: DateOrder::Mdy,
    };
    let mut text = String::new();
    format_local(whole, style, &mut text, |_| {});
    let (time, year) = text.rsplit_once(' ').unwrap_or((&text, ""));
    out.push_str(time);
    out.push('.');
    let frac = us.rem_euclid(1_000_000) as u32;
    push2(out, frac / 10_000);
    push2(out, frac / 100);
    push2(out, frac);
    out.push(' ');
    out.push_str(year);
}

/// `EncodeTimezone`: `+hh[:mm[:ss]]`, for so many seconds east of UTC, the
/// minutes always `with_minutes`.
pub(super) fn push_offset(out: &mut String, east: i32, with_minutes: bool) {
    let secs = east.unsigned_abs();
    out.push(if east < 0 { '-' } else { '+' });
    match secs / 3600 {
        hours @ ..100 => push2(out, hours),
        hours => push_number(out, u64::from(hours)),
    }
    if with_minutes || !secs.is_multiple_of(3600) {
        out.push(':');
        push2(out, secs / 60 % 60);
        if !secs.is_multiple_of(60) {
            out.push(':');
            push2(out, secs % 60);
        }
    }
}

/// `EncodeDateTime` of finite `us`; `zone` writes the time zone.
pub(super) fn format_local(
    us: i64,
    style: DateStyle,
    out: &mut String,
    zone: impl FnOnce(&mut String),
) {
    let days = us.div_euclid(USECS_PER_DAY);
    let tod = us.rem_euclid(USECS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    let secs = (tod / 1_000_000) as u32;
    let time = |out: &mut String| {
        push2(out, secs / 3600);
        out.push(':');
        push2(out, secs / 60 % 60);
        out.push(':');
        push_seconds(out, secs % 60, tod % 1_000_000);
    };
    if style.output == DateOutput::Postgres {
        // `j2day`: 2000-01-01 was a Saturday.
        out.push_str(DAYS[(days + 6).rem_euclid(7) as usize]);
        out.push(' ');
        let month = MONTHS[m as usize - 1];
        if style.order == DateOrder::Dmy {
            push2(out, d);
            out.push(' ');
            out.push_str(month);
        } else {
            out.push_str(month);
            out.push(' ');
            push2(out, d);
        }
        out.push(' ');
        time(out);
        out.push(' ');
        push_year(out, y);
    } else {
        push_date(out, style, y, m, d);
        out.push(if style.output == DateOutput::Xsd {
            'T'
        } else {
            ' '
        });
        time(out);
    }
    zone(out);
    if y <= 0 {
        out.push_str(" BC");
    }
}
