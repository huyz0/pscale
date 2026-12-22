//! Arithmetic and casts of dates, times and intervals that do not depend on
//! the session's time zone.

use super::kernel::{Bool, Date, Float8, Int4, Interval, Time, TimeTz, Timestamp, TimestampTz};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::datetime::{self, DATE_INFINITY, DATE_NEG_INFINITY};
use crate::scalar::{interval, time, timestamptz};
use crate::types::{self, TypeKind};

table! {
    1140 "date_mi" (a: Date, b: Date) -> Int4 = days_between(a, b);
    1141 "date_pli" (d: Date, n: Int4) -> Date = moved(d, n.into());
    1142 "date_mii" (d: Date, n: Int4) -> Date = moved(d, -i64::from(n));
    2550 "integer_pl_date" (n: Int4, d: Date) -> Date = moved(d, n.into());
    2071 "date_pl_interval" (d: Date, v: Interval) -> Timestamp = plus(d, v);
    2546 "interval_pl_date" (v: Interval, d: Date) -> Timestamp = plus(d, v);
    2072 "date_mi_interval" (d: Date, v: Interval) -> Timestamp =
        timestamptz::sub(datetime::date_to_timestamp(d)?, v, None);
    1272 "datetime_pl" (d: Date, t: Time) -> Timestamp = datetime::date_and_time(d, t);
    1296 "timedate_pl" (t: Time, d: Date) -> Timestamp = datetime::date_and_time(d, t);
    2025 "timestamp" (d: Date, t: Time) -> Timestamp = datetime::date_and_time(d, t);
    1297 "datetimetz_pl" (d: Date, t: TimeTz) -> TimestampTz = datetime::date_and_timetz(d, t);
    1298 "timetzdate_pl" (t: TimeTz, d: Date) -> TimestampTz = datetime::date_and_timetz(d, t);
    1359 "timestamptz" (d: Date, t: TimeTz) -> TimestampTz = datetime::date_and_timetz(d, t);
    2024 "timestamp" (d: Date) -> Timestamp = datetime::date_to_timestamp(d);
    2029 "date" (t: Timestamp) -> Date = Ok(datetime::timestamp_to_date(t));
    1370 "interval" (t: Time) -> Interval = Ok(hours(t));
    1419 "time" (v: Interval) -> Time = time::interval_to_time(v);
    2046 "time" (t: TimeTz) -> Time = Ok(t.micros);
    1200 "interval" (v: Interval, p: Int4) -> Interval = interval::round(v, p);
    1961 "timestamp" (t: Timestamp, p: Int4) -> Timestamp = datetime::round_timestamp(t, p);
    1967 "timestamptz" (t: TimestampTz, p: Int4) -> TimestampTz = datetime::round_timestamp(t, p);
    1968 "time" (t: Time, p: Int4) -> Time = Ok(time::round_time(t, p));
    1969 "timetz" (t: TimeTz, p: Int4) -> TimeTz = Ok(types::TimeTz {
        micros: time::round_time(t.micros, p),
        zone: t.zone,
    }
    .key());
    1168 "interval_um" (v: Interval) -> Interval = interval::neg(v);
    1169 "interval_pl" (a: Interval, b: Interval) -> Interval = interval::add(a, b);
    1170 "interval_mi" (a: Interval, b: Interval) -> Interval = interval::sub(a, b);
    1618 "interval_mul" (v: Interval, by: Float8) -> Interval = interval::mul(v, by);
    1624 "mul_d_interval" (by: Float8, v: Interval) -> Interval = interval::mul(v, by);
    1326 "interval_div" (v: Interval, by: Float8) -> Interval = interval::div(v, by);
    1175 "justify_hours" (v: Interval) -> Interval = interval::justify_hours(v);
    1295 "justify_days" (v: Interval) -> Interval = interval::justify_days(v);
    2711 "justify_interval" (v: Interval) -> Interval = interval::justify_interval(v);
    1690 "time_mi_time" (a: Time, b: Time) -> Interval = Ok(hours(a - b));
    1747 "time_pl_interval" (t: Time, v: Interval) -> Time = time::time_add(t, v);
    1848 "interval_pl_time" (v: Interval, t: Time) -> Time = time::time_add(t, v);
    1748 "time_mi_interval" (t: Time, v: Interval) -> Time = time::time_sub(t, v);
    1749 "timetz_pl_interval" (t: TimeTz, v: Interval) -> TimeTz = of_clock(t, time::time_add(t.micros, v));
    2547 "interval_pl_timetz" (v: Interval, t: TimeTz) -> TimeTz = of_clock(t, time::time_add(t.micros, v));
    1750 "timetz_mi_interval" (t: TimeTz, v: Interval) -> TimeTz = of_clock(t, time::time_sub(t.micros, v));
    2031 "timestamp_mi" (a: Timestamp, b: Timestamp) -> Interval = timestamptz::between(a, b);
    1188 "timestamptz_mi" (a: TimestampTz, b: TimestampTz) -> Interval = timestamptz::between(a, b);
    2032 "timestamp_pl_interval" (t: Timestamp, v: Interval) -> Timestamp = timestamptz::add(t, v, None);
    2548 "interval_pl_timestamp" (v: Interval, t: Timestamp) -> Timestamp = timestamptz::add(t, v, None);
    2033 "timestamp_mi_interval" (t: Timestamp, v: Interval) -> Timestamp = timestamptz::sub(t, v, None);
    1373 "isfinite" (d: Date) -> Bool = Ok(u8::from(d != DATE_INFINITY && d != DATE_NEG_INFINITY));
    1389 "isfinite" (t: TimestampTz) -> Bool = Ok(u8::from(datetime::is_finite(t)));
    1390 "isfinite" (v: Interval) -> Bool = Ok(u8::from(v.is_finite()));
    2048 "isfinite" (t: Timestamp) -> Bool = Ok(u8::from(datetime::is_finite(t)));
}

/// The function that rounds a type to its typmod.
pub(super) fn rounding(kind: TypeKind) -> Option<u32> {
    Some(match kind {
        TypeKind::Time => 1968,
        TypeKind::TimeTz => 1969,
        TypeKind::Timestamp => 1961,
        TypeKind::TimestampTz => 1967,
        TypeKind::Interval => 1200,
        _ => return None,
    })
}

fn bad_date(message: &'static str) -> ExecError {
    ExecError::new(SqlState::DatetimeFieldOverflow, message)
}

fn days_between(a: i32, b: i32) -> Result<i32> {
    let ends = [DATE_INFINITY, DATE_NEG_INFINITY];
    if ends.contains(&a) || ends.contains(&b) {
        return Err(bad_date("cannot subtract infinite dates"));
    }
    Ok(a.wrapping_sub(b))
}

fn moved(d: i32, days: i64) -> Result<i32> {
    if matches!(d, DATE_INFINITY | DATE_NEG_INFINITY) {
        return Ok(d);
    }
    datetime::valid_date(i64::from(d) + days).ok_or_else(|| bad_date("date out of range"))
}

fn plus(d: i32, v: types::Interval) -> Result<i64> {
    timestamptz::add(datetime::date_to_timestamp(d)?, v, None)
}

fn hours(micros: i64) -> types::Interval {
    types::Interval {
        micros,
        ..types::Interval::default()
    }
}

/// `t` on the same clocks at another time of day.
fn of_clock(t: types::TimeTz, micros: Result<i64>) -> Result<u128> {
    Ok(types::TimeTz {
        micros: micros?,
        zone: t.zone,
    }
    .key())
}
