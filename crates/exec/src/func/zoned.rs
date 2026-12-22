//! Functions of dates and times that depend on the session's time zone or
//! on one they are given.

use std::cell::{OnceCell, RefCell};

use super::kernel::{
    Date, Int4, Interval, Reader, Text, Time, TimeTz, Timestamp, TimestampTz, fixed, partial,
};
use super::{Entry, Run};
use crate::batch::Sel;
use crate::error::Result;
use crate::eval::Val;
use crate::func::kernel::{Arg, Ret};
use crate::scalar::eval::Env;
use crate::scalar::time::{at_offset, time_to_timetz};
use crate::scalar::timestamptz::{self as tstz, Named, zone_named};
use crate::scalar::{datetime, interval_in};
use crate::types::{self, Datum, TypeKind};

/// Entries as [`table`](super::table) makes them, of functions that read
/// the session: `$run` is `Strict`, or `Partial` with a body of an
/// `Option`, and `$stable` whether the result depends on it.
macro_rules! zoned {
    ($name:ident; $($oid:literal $fname:literal ($($a:ident: $k:ident),*) -> $r:ident
        $run:ident $stable:literal |$env:ident| = $body:expr;)*) => {
        pub(super) static $name: &[Entry] = &[$(Entry {
            oid: $oid,
            name: $fname,
            args: &[$(<$k as Arg>::KIND),*],
            ret: <$r as Arg>::KIND,
            stable: $stable,
            run: Run::$run(
                |args, n, sel, $env| {
                    let mut each = args.iter();
                    $(let $a = Reader::<$k>::new(each.next().expect("an argument"));)*
                    zoned!(@batch $run $r, args, n, sel, |i| {
                        $(let $a = $a.get(i);)*
                        $body
                    })
                },
                |args, $env| {
                    let mut each = args.iter();
                    $(let $a = <$k as Arg>::of(each.next().expect("an argument"));)*
                    zoned!(@row $run $r, $body)
                },
            ),
        },)*];
    };
    (@batch Strict $r:ident, $args:expr, $n:expr, $sel:expr, $f:expr) => {
        fixed::<$r>($args, $n, $sel, $f)
    };
    (@batch Partial $r:ident, $args:expr, $n:expr, $sel:expr, $f:expr) => {
        partial::<$r>($args, $n, $sel, $f)
    };
    (@row Strict $r:ident, $body:expr) => {{
        let v: Result<<$r as Ret>::Item> = $body;
        v.map(<$r as Ret>::datum)
    }};
    (@row Partial $r:ident, $body:expr) => {{
        let v: Result<Option<<$r as Ret>::Item>> = $body;
        v.map(|v| v.map_or(Datum::Null, <$r as Ret>::datum))
    }};
}

pub(super) use zoned;

zoned! { TABLE;
    1174 "timestamptz" (d: Date) -> TimestampTz Strict true |env| = tstz::from_date(d, &env.style.zone);
    2028 "timestamptz" (t: Timestamp) -> TimestampTz Strict true |env| = tstz::from_timestamp(t, &env.style.zone);
    1176 "timestamptz" (d: Date, t: Time) -> TimestampTz Strict true |env| =
        tstz::from_timestamp(datetime::date_and_time(d, t)?, &env.style.zone);
    1178 "date" (t: TimestampTz) -> Date Strict true |env| = Ok(tstz::to_date(t, &env.style.zone));
    2027 "timestamp" (t: TimestampTz) -> Timestamp Strict true |env| = tstz::to_timestamp(t, &env.style.zone);
    1316 "time" (t: Timestamp) -> Time Partial false |_env| =
        Ok(datetime::is_finite(t).then(|| t.rem_euclid(datetime::USECS_PER_DAY)));
    2019 "time" (t: TimestampTz) -> Time Partial true |env| =
        Ok(tstz::time_of(t, &env.style.zone).map(|(micros, _)| micros));
    1388 "timetz" (t: TimestampTz) -> TimeTz Partial true |env| =
        Ok(tstz::time_of(t, &env.style.zone).map(|(micros, zone)| types::TimeTz { micros, zone }.key()));
    2047 "timetz" (t: Time) -> TimeTz Strict true |env| =
        time_to_timetz(t, env.style.clock(env.now)).map(types::TimeTz::key);
    1189 "timestamptz_pl_interval" (t: TimestampTz, v: Interval) -> TimestampTz Strict true |env| =
        tstz::add(t, v, Some(&env.style.zone));
    2549 "interval_pl_timestamptz" (v: Interval, t: TimestampTz) -> TimestampTz Strict true |env| =
        tstz::add(t, v, Some(&env.style.zone));
    1190 "timestamptz_mi_interval" (t: TimestampTz, v: Interval) -> TimestampTz Strict true |env| =
        tstz::sub(t, v, Some(&env.style.zone));
    1026 "timezone" (z: Interval, t: TimestampTz) -> Timestamp Strict false |env| = {
        if datetime::is_finite(t) { tstz::shifted(t, -tstz::interval_zone(z, env.style)? as i32) } else { Ok(t) }
    };
    2070 "timezone" (z: Interval, t: Timestamp) -> TimestampTz Strict false |env| = {
        if datetime::is_finite(t) { tstz::shifted(t, tstz::interval_zone(z, env.style)? as i32) } else { Ok(t) }
    };
    2038 "timezone" (z: Interval, t: TimeTz) -> TimeTz Strict false |env| =
        Ok(at_offset(t, -tstz::interval_zone(z, env.style)? as i32).key());
    6334 "timezone" (t: TimestampTz) -> Timestamp Strict true |env| = tstz::to_timestamp(t, &env.style.zone);
    6335 "timezone" (t: Timestamp) -> TimestampTz Strict true |env| = tstz::from_timestamp(t, &env.style.zone);
    6336 "timezone" (t: TimeTz) -> TimeTz Strict true |env| =
        // `timetz_at_local` passes the zone's name on, which may also be an
        // abbreviation, as `CET` is.
        timetz_at(&zone_named(env.style.zone.name().as_bytes())?, t, env).map(types::TimeTz::key);
}

/// The function that casts one date or time type to another.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    use TypeKind::{Date, Interval, Time, TimeTz, Timestamp, TimestampTz};
    Some(match (from, to) {
        (Date, Timestamp) => 2024,
        (Date, TimestampTz) => 1174,
        (Time, Interval) => 1370,
        (Time, TimeTz) => 2047,
        (Timestamp, Date) => 2029,
        (Timestamp, Time) => 1316,
        (Timestamp, TimestampTz) => 2028,
        (TimestampTz, Date) => 1178,
        (TimestampTz, Time) => 2019,
        (TimestampTz, Timestamp) => 2027,
        (TimestampTz, TimeTz) => 1388,
        (Interval, Time) => 1419,
        (TimeTz, Time) => 2046,
        _ => return None,
    })
}

/// Functions that are not in `pg_proc`: [`super::Func::comparable`]'s
/// (Postgres compares each pair of types by one of its own), and
/// [`super::Func::interval_literal`].
pub(super) static OTHERS: &[Entry] = {
    zoned! { ENTRIES;
        1 "comparable" (d: Date) -> Timestamp Strict false |_env| =
            Ok(datetime::date_to_timestamp(d).unwrap_or(datetime::TS_INFINITY - 1));
        2 "comparable" (d: Date) -> TimestampTz Strict true |env| =
            Ok(match datetime::date_to_timestamp(d) {
                Ok(t) => tstz::comparable(t, &env.style.zone),
                Err(_) => datetime::TS_INFINITY - 1,
            });
        3 "comparable" (t: Timestamp) -> TimestampTz Strict true |env| =
            Ok(tstz::comparable(t, &env.style.zone));
        4 "interval_in" (s: Text, typmod: Int4) -> Interval Strict true |env| =
            interval_in(s, typmod, env.style);
    }
    ENTRIES
};

/// `AT TIME ZONE` a name: the zone is looked up once for as long as rows
/// name the same.
fn named_batch<A: for<'a> Arg<Ref<'a> = T>, R: Ret, T>(
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    f: impl Fn(&Named<'_>, T) -> Result<R::Item>,
    skips: impl Fn(&T) -> Option<R::Item>,
) -> Result<Val<'static>> {
    let (zones, times) = (Reader::<Text>::new(&args[0]), Reader::<A>::new(&args[1]));
    if let Val::Const(..) = &args[0] {
        // Read at the first time that needs it.
        let zone: OnceCell<Named<'_>> = OnceCell::new();
        return fixed::<R>(args, n, sel, |i| {
            let t = times.get(i);
            if let Some(v) = skips(&t) {
                return Ok(v);
            }
            match zone.get() {
                Some(zone) => f(zone, t),
                None => {
                    let named = zone_named(zones.get(i))?;
                    f(zone.get_or_init(|| named), t)
                }
            }
        });
    }
    let last: RefCell<Option<(&[u8], Named<'_>)>> = RefCell::new(None);
    fixed::<R>(args, n, sel, |i| {
        let (name, t) = (zones.get(i), times.get(i));
        // An infinity is the same in every zone, even an unknown one.
        if let Some(v) = skips(&t) {
            return Ok(v);
        }
        let mut last = last.borrow_mut();
        match &*last {
            Some((seen, zone)) if *seen == name => f(zone, t),
            _ => f(&last.insert((name, zone_named(name)?)).1, t),
        }
    })
}

fn infinity(t: &i64) -> Option<i64> {
    (!datetime::is_finite(*t)).then_some(*t)
}

/// One row of `AT TIME ZONE`.
fn named_row(args: &[Datum], env: &Env<'_>) -> Result<Datum> {
    let name = args[0].bytes().unwrap_or_default();
    Ok(match &args[1] {
        Datum::TimestampTz(t) if !datetime::is_finite(*t) => Datum::Timestamp(*t),
        Datum::Timestamp(t) if !datetime::is_finite(*t) => Datum::TimestampTz(*t),
        Datum::TimestampTz(t) => Datum::Timestamp(tstz::at_zone(&zone_named(name)?, *t)?),
        Datum::Timestamp(t) => Datum::TimestampTz(tstz::from_zone(&zone_named(name)?, *t)?),
        Datum::TimeTz(t) => Datum::TimeTz(timetz_at(&zone_named(name)?, *t, env)?),
        d => unreachable!("{d:?} is of another type"),
    })
}

/// `timetz_zone`: by the zone's offset at the start of the transaction.
fn timetz_at(zone: &Named<'_>, t: types::TimeTz, env: &Env<'_>) -> Result<types::TimeTz> {
    let now = match zone {
        Named::Fixed(_) => 0,
        _ => tstz::transaction_start(env.style.clock(env.now))?,
    };
    Ok(at_offset(t, -zone.offset_at(now)))
}

/// `timezone(text, …)`.
pub(super) static ZONES: &[Entry] = &[
    Entry {
        oid: 1159,
        name: "timezone",
        args: &[TypeKind::Text, TypeKind::TimestampTz],
        ret: TypeKind::Timestamp,
        stable: false,
        run: Run::Strict(
            |args, n, sel, _| {
                named_batch::<TimestampTz, Timestamp, i64>(args, n, sel, tstz::at_zone, infinity)
            },
            named_row,
        ),
    },
    Entry {
        oid: 2069,
        name: "timezone",
        args: &[TypeKind::Text, TypeKind::Timestamp],
        ret: TypeKind::TimestampTz,
        stable: false,
        run: Run::Strict(
            |args, n, sel, _| {
                named_batch::<Timestamp, TimestampTz, i64>(args, n, sel, tstz::from_zone, infinity)
            },
            named_row,
        ),
    },
    Entry {
        oid: 2037,
        name: "timezone",
        args: &[TypeKind::Text, TypeKind::TimeTz],
        ret: TypeKind::TimeTz,
        stable: true,
        run: Run::Strict(
            |args, n, sel, env| {
                named_batch::<TimeTz, TimeTz, types::TimeTz>(
                    args,
                    n,
                    sel,
                    |zone, t| timetz_at(zone, t, env).map(types::TimeTz::key),
                    |_| None,
                )
            },
            named_row,
        ),
    },
];
