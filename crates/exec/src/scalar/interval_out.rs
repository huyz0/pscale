//! `interval` output (`EncodeInterval` of Postgres's `datetime.c`) in
//! every `IntervalStyle`.

use std::fmt::Write;

use super::dt_out::{push_number, push_seconds, push2};
use crate::types::Interval;

/// The `IntervalStyle` setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IntervalStyle {
    /// `postgres`: `1 year 2 mons 3 days 04:05:06`, the default.
    #[default]
    Postgres,
    /// `postgres_verbose`: `@ 1 year 2 mons 3 days 4 hours 5 mins 6 secs`.
    Verbose,
    /// `sql_standard`: `+1-2 +3 +4:05:06`.
    SqlStandard,
    /// `iso_8601`: `P1Y2M3DT4H5M6S`.
    Iso,
}

/// `struct pg_itm`; the parts of the time have one sign, as have years
/// and months.
struct Parts {
    years: i64,
    months: i64,
    days: i64,
    hours: i64,
    mins: i64,
    secs: i64,
    micros: i64,
}

impl Parts {
    fn of(v: Interval) -> Parts {
        let secs = v.micros / 1_000_000;
        Parts {
            years: (v.months / 12).into(),
            months: (v.months % 12).into(),
            days: v.days.into(),
            hours: secs / 3600,
            mins: secs / 60 % 60,
            secs: secs % 60,
            micros: v.micros % 1_000_000,
        }
    }
}

/// `interval_out`.
pub fn format_interval(v: Interval, style: IntervalStyle, out: &mut String) {
    if v == Interval::INFINITY {
        return out.push_str("infinity");
    }
    if v == Interval::NEG_INFINITY {
        return out.push_str("-infinity");
    }
    let p = Parts::of(v);
    match style {
        IntervalStyle::Postgres => postgres(&p, v.micros, out),
        IntervalStyle::Verbose => verbose(&p, v.micros, out),
        IntervalStyle::SqlStandard => sql_standard(&p, v, out),
        IntervalStyle::Iso => iso(&p, v.micros, out),
    }
}

/// Appends formatted text; a `String` takes all of it.
macro_rules! put {
    ($out:expr, $($arg:tt)*) => {
        write!($out, $($arg)*).unwrap_or(())
    };
}

/// `:mm:ss[.ffffff]`, without signs.
fn clock(p: &Parts, out: &mut String) {
    out.push(':');
    push2(out, p.mins.unsigned_abs() as u32);
    out.push(':');
    push_seconds(out, p.secs.unsigned_abs() as u32, p.micros.abs());
}

/// `ss[.ffffff]`, the seconds not padded, without a sign.
fn seconds(p: &Parts, out: &mut String) {
    let from = out.len();
    push_seconds(out, p.secs.unsigned_abs() as u32, p.micros.abs());
    if out.as_bytes()[from] == b'0' {
        out.remove(from);
    }
}

fn postgres(p: &Parts, time: i64, out: &mut String) {
    let (mut first, mut before) = (true, false);
    for (n, unit) in [(p.years, "year"), (p.months, "mon"), (p.days, "day")] {
        if n == 0 {
            continue;
        }
        if !first {
            out.push(' ');
        }
        // Each part's sign shows on the next one only.
        if before && n > 0 {
            out.push('+');
        }
        if n < 0 {
            out.push('-');
        }
        push_number(out, n.unsigned_abs());
        out.push(' ');
        out.push_str(unit);
        if n != 1 {
            out.push('s');
        }
        (first, before) = (false, n < 0);
    }
    if first || time != 0 {
        if !first {
            out.push(' ');
        }
        if time < 0 {
            out.push('-');
        } else if before {
            out.push('+');
        }
        let hours = p.hours.unsigned_abs();
        if hours < 10 {
            out.push('0');
        }
        push_number(out, hours);
        clock(p, out);
    }
}

fn verbose(p: &Parts, time: i64, out: &mut String) {
    out.push('@');
    let (mut first, mut ago) = (true, false);
    let parts = [
        (p.years, "year"),
        (p.months, "mon"),
        (p.days, "day"),
        (p.hours, "hour"),
        (p.mins, "min"),
    ];
    for (n, unit) in parts {
        if n == 0 {
            continue;
        }
        // The first part's sign is said by `ago`.
        if first {
            ago = n < 0;
        }
        let n = if ago { -n } else { n };
        put!(out, " {n} {unit}{}", if n == 1 { "" } else { "s" });
        first = false;
    }
    if p.secs != 0 || p.micros != 0 {
        out.push(' ');
        if first {
            ago = time < 0;
        } else if ago != (time < 0) {
            out.push('-');
        }
        seconds(p, out);
        let one = p.secs.abs() == 1 && p.micros == 0;
        out.push_str(if one { " sec" } else { " secs" });
        first = false;
    }
    if first {
        out.push_str(" 0");
    }
    if ago {
        out.push_str(" ago");
    }
}

fn sql_standard(p: &Parts, v: Interval, out: &mut String) {
    let all = [i64::from(v.months), p.days, v.micros];
    let (minus, plus) = (all.iter().any(|&n| n < 0), all.iter().any(|&n| n > 0));
    let years = v.months != 0;
    let days = v.days != 0 || v.micros != 0;
    if !minus && !plus {
        out.push('0');
    } else if (minus && plus) || (years && days) {
        // Not a value of the standard's: every part has a sign.
        let sign = |n: i64| if n < 0 { '-' } else { '+' };
        put!(
            out,
            "{}{}-{} {}{} {}{}",
            sign(v.months.into()),
            p.years.abs(),
            p.months.abs(),
            sign(p.days),
            p.days.abs(),
            sign(v.micros),
            p.hours.abs(),
        );
        clock(p, out);
    } else {
        if minus {
            out.push('-');
        }
        if years {
            put!(out, "{}-{}", p.years.abs(), p.months.abs());
            return;
        }
        if p.days != 0 {
            put!(out, "{} ", p.days.abs());
        }
        put!(out, "{}", p.hours.abs());
        clock(p, out);
    }
}

fn iso(p: &Parts, time: i64, out: &mut String) {
    let part = |n: i64, unit: char, out: &mut String| {
        if n != 0 {
            put!(out, "{n}{unit}");
        }
    };
    if p.years == 0 && p.months == 0 && p.days == 0 && time == 0 {
        return out.push_str("PT0S");
    }
    out.push('P');
    part(p.years, 'Y', out);
    part(p.months, 'M', out);
    part(p.days, 'D', out);
    if time != 0 {
        out.push('T');
    }
    part(p.hours, 'H', out);
    part(p.mins, 'M', out);
    if p.secs != 0 || p.micros != 0 {
        if time < 0 {
            out.push('-');
        }
        seconds(p, out);
        out.push('S');
    }
}
