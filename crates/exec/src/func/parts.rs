//! Functions that take dates and times apart and put them together:
//! `extract`, `date_trunc`, `age`, `make_date`, `now` and their kin.

use std::cell::RefCell;

use super::kernel::{
    Arg, Date, Float8, Int2, Int4, Interval, Num, Reader, Ret, Text, Time, TimeTz, Timestamp,
    TimestampTz, fixed, partial,
};
use super::zoned::zoned;
use super::{Entry, Run};
use crate::batch::Column;
use crate::error::Result;
use crate::eval::Val;
use crate::scalar::dt_units::Named;
use crate::scalar::eval::Env;
use crate::scalar::tz::Zone;
use crate::scalar::{datetime, dt_make, dt_part, dt_trunc, timestamptz as tstz};
use crate::types::{Datum, TypeKind};

/// `uuid` arguments, as big-endian numbers.
pub(super) struct Uuid;

impl Arg for Uuid {
    const KIND: TypeKind = TypeKind::Uuid;
    type Ref<'a> = u128;
    type Rows<'a> = &'a [u128];
    fn rows(c: &Column) -> &[u128] {
        <TimeTz as Arg>::rows(c)
    }
    #[inline]
    fn at<'a: 'a>(rows: &'a [u128], i: usize) -> u128 {
        rows[i]
    }
    fn of(d: &Datum) -> u128 {
        match d {
            Datum::Uuid(v) => u128::from_be_bytes(*v),
            _ => unreachable!("{d:?} is of another type"),
        }
    }
}

/// The start of the transaction.
fn now(env: &Env<'_>) -> Result<i64> {
    tstz::transaction_start(env.style.clock(env.now))
}

/// Midnight of the transaction's day, as clocks count.
fn today(env: &Env<'_>) -> Result<i64> {
    datetime::date_to_timestamp(tstz::to_date(now(env)?, &env.style.zone))
}

const fn start(oid: u32, name: &'static str) -> Entry {
    Entry {
        oid,
        name,
        args: &[],
        ret: TypeKind::TimestampTz,
        stable: true,
        run: Run::Row(|_, env| now(env).map(Datum::TimestampTz)),
    }
}

/// Functions of no argument.
pub(super) static NOW: &[Entry] = &[start(1299, "now"), start(2647, "transaction_timestamp")];

zoned! { TABLE;
    1199 "age" (a: TimestampTz, b: TimestampTz) -> Interval Strict true |env| =
        dt_trunc::age(a, b, Some(&env.style.zone));
    2058 "age" (a: Timestamp, b: Timestamp) -> Interval Strict false |_env| = dt_trunc::age(a, b, None);
    1386 "age" (t: TimestampTz) -> Interval Strict true |env| = {
        let zone = &env.style.zone;
        dt_trunc::age(tstz::from_timestamp(today(env)?, zone)?, t, Some(zone))
    };
    2059 "age" (t: Timestamp) -> Interval Strict true |env| = dt_trunc::age(today(env)?, t, None);
    6177 "date_bin" (v: Interval, t: Timestamp, from: Timestamp) -> Timestamp Strict false |_env| =
        dt_trunc::bin(v, t, from);
    6178 "date_bin" (v: Interval, t: TimestampTz, from: TimestampTz) -> TimestampTz Strict false |_env| =
        dt_trunc::bin(v, t, from);
    3846 "make_date" (y: Int4, m: Int4, d: Int4) -> Date Strict false |_env| = dt_make::date(y, m, d);
    3847 "make_time" (h: Int4, m: Int4, s: Float8) -> Time Strict false |_env| = dt_make::time(h, m, s);
    3461 "make_timestamp" (y: Int4, m: Int4, d: Int4, h: Int4, mi: Int4, s: Float8) -> Timestamp
        Strict false |_env| = dt_make::timestamp((y, m, d), (h, mi, s));
    3462 "make_timestamptz" (y: Int4, m: Int4, d: Int4, h: Int4, mi: Int4, s: Float8) -> TimestampTz
        Strict true |env| = tstz::from_timestamp(dt_make::timestamp((y, m, d), (h, mi, s))?, &env.style.zone);
    3463 "make_timestamptz" (y: Int4, m: Int4, d: Int4, h: Int4, mi: Int4, s: Float8, z: Text) -> TimestampTz
        Strict true |_env| = dt_make::in_zone(dt_make::timestamp((y, m, d), (h, mi, s))?, z);
    3464 "make_interval" (y: Int4, m: Int4, w: Int4, d: Int4, h: Int4, mi: Int4, s: Float8) -> Interval
        Strict false |_env| = dt_make::interval([y, m, w, d, h, mi], s);
    1158 "to_timestamp" (s: Float8) -> TimestampTz Strict false |_env| = dt_make::from_unix(s);
    6221 "date_add" (t: TimestampTz, v: Interval) -> TimestampTz Strict true |env| =
        tstz::add(t, v, Some(&env.style.zone));
    6223 "date_subtract" (t: TimestampTz, v: Interval) -> TimestampTz Strict true |env| =
        tstz::sub(t, v, Some(&env.style.zone));
    6342 "uuid_extract_timestamp" (v: Uuid) -> TimestampTz Partial false |_env| = Ok(dt_make::uuid_time(v));
    6343 "uuid_extract_version" (v: Uuid) -> Int2 Partial false |_env| = Ok(dt_make::uuid_version(v));
}

/// The units of a batch's rows: read once if all rows name the same.
struct Units<'a> {
    names: Reader<'a, Text>,
    same: Option<Named<'a>>,
    read: fn(&'a [u8]) -> Named<'a>,
}

impl<'a> Units<'a> {
    fn new(v: &'a Val<'_>, read: fn(&'a [u8]) -> Named<'a>) -> Units<'a> {
        let names = Reader::new(v);
        let same = match &names {
            &Reader::Same(name) => Some(read(name)),
            Reader::Rows(_) => None,
        };
        Units { names, same, read }
    }

    #[inline]
    fn get(&self, i: usize) -> Named<'a> {
        match self.same {
            Some(unit) => unit,
            None => (self.read)(self.names.get(i)),
        }
    }
}

/// The zones of a batch's rows: looked up when the name changes.
struct Zones<'a> {
    names: Reader<'a, Text>,
    last: RefCell<Option<(&'a [u8], Zone)>>,
}

impl<'a> Zones<'a> {
    fn new(v: &'a Val<'_>) -> Zones<'a> {
        Zones {
            names: Reader::new(v),
            last: RefCell::new(None),
        }
    }

    #[inline]
    fn with<T>(&self, i: usize, f: impl FnOnce(&Zone) -> Result<T>) -> Result<T> {
        let name = self.names.get(i);
        let mut last = self.last.borrow_mut();
        match &*last {
            Some((seen, zone)) if *seen == name => f(zone),
            _ => f(&last.insert((name, dt_make::zone_of(name)?)).1),
        }
    }
}

/// `date_add` and `date_subtract` in a zone they are given.
macro_rules! moved {
    ($oid:literal, $name:literal, $f:ident) => {
        Entry {
            oid: $oid,
            name: $name,
            args: &[TypeKind::TimestampTz, TypeKind::Interval, TypeKind::Text],
            ret: TypeKind::TimestampTz,
            stable: false,
            run: Run::Strict(
                |args, n, sel, _| {
                    let times = Reader::<TimestampTz>::new(&args[0]);
                    let (by, zones) = (Reader::<Interval>::new(&args[1]), Zones::new(&args[2]));
                    fixed::<TimestampTz>(args, n, sel, |i| {
                        zones.with(i, |zone| tstz::$f(times.get(i), by.get(i), Some(zone)))
                    })
                },
                |args, _| {
                    let zone = dt_make::zone_of(<Text as Arg>::of(&args[2]))?;
                    let (t, by) = (
                        <TimestampTz as Arg>::of(&args[0]),
                        <Interval as Arg>::of(&args[1]),
                    );
                    tstz::$f(t, by, Some(&zone)).map(Datum::TimestampTz)
                },
            ),
        }
    };
}

/// Entries of functions of a unit's name and a value, whose body returns
/// an `Option`.
macro_rules! units {
    ($($oid:literal $name:literal $read:ident ($v:ident: $k:ident) -> $r:ident $stable:literal
        |$unit:ident, $env:ident| = $body:expr;)*) => {
        &[$(Entry {
            oid: $oid,
            name: $name,
            args: &[TypeKind::Text, <$k as Arg>::KIND],
            ret: <$r as Arg>::KIND,
            stable: $stable,
            run: Run::Partial(
                |args, n, sel, $env| {
                    let (units, values) = (Units::new(&args[0], Named::$read), Reader::<$k>::new(&args[1]));
                    partial::<$r>(args, n, sel, |i| {
                        let ($unit, $v) = (units.get(i), values.get(i));
                        $body
                    })
                },
                |args, $env| {
                    let ($unit, $v) = (Named::$read(<Text as Arg>::of(&args[0])), <$k as Arg>::of(&args[1]));
                    let v: Result<Option<<$r as Ret>::Item>> = $body;
                    v.map(|v| v.map_or(Datum::Null, <$r as Ret>::datum))
                },
            ),
        },)*
        Entry {
            oid: 1284,
            name: "date_trunc",
            args: &[TypeKind::Text, TypeKind::TimestampTz, TypeKind::Text],
            ret: TypeKind::TimestampTz,
            stable: false,
            run: Run::Strict(
                |args, n, sel, _| {
                    let (units, times) = (Units::new(&args[0], Named::interval), Reader::<TimestampTz>::new(&args[1]));
                    let zones = Zones::new(&args[2]);
                    fixed::<TimestampTz>(args, n, sel, |i| {
                        let t = times.get(i);
                        // An infinity is the same in any zone, even an unknown one.
                        if !datetime::is_finite(t) {
                            return Ok(t);
                        }
                        zones.with(i, |zone| dt_trunc::timestamp(units.get(i), t, Some(zone)))
                    })
                },
                |args, _| {
                    let t = <TimestampTz as Arg>::of(&args[1]);
                    if !datetime::is_finite(t) {
                        return Ok(Datum::TimestampTz(t));
                    }
                    let zone = dt_make::zone_of(<Text as Arg>::of(&args[2]))?;
                    let unit = Named::interval(<Text as Arg>::of(&args[0]));
                    dt_trunc::timestamp(unit, t, Some(&zone)).map(Datum::TimestampTz)
                },
            ),
        },
        moved!(6222, "date_add", add),
        moved!(6273, "date_subtract", sub),
        ]
    };
}

/// Functions that are given a unit's or a zone's name.
pub(super) static NAMED: &[Entry] = units! {
    6199 "extract" field (v: Date) -> Num false |unit, _env| = dt_part::date(unit, v);
    6200 "extract" field (v: Time) -> Num false |unit, _env| = dt_part::time(unit, v).map(Some);
    6201 "extract" field (v: TimeTz) -> Num false |unit, _env| = dt_part::timetz(unit, v).map(Some);
    6202 "extract" field (v: Timestamp) -> Num false |unit, _env| = dt_part::timestamp(unit, v, None);
    6203 "extract" field (v: TimestampTz) -> Num true |unit, env| =
        dt_part::timestamp(unit, v, Some(&env.style.zone));
    6204 "extract" field (v: Interval) -> Num false |unit, _env| = dt_part::interval(unit, v);
    1384 "date_part" field (v: Date) -> Float8 false |unit, _env| =
        dt_part::timestamp(unit, datetime::date_to_timestamp(v)?, None);
    1385 "date_part" field (v: Time) -> Float8 false |unit, _env| = dt_part::time(unit, v).map(Some);
    1273 "date_part" field (v: TimeTz) -> Float8 false |unit, _env| = dt_part::timetz(unit, v).map(Some);
    2021 "date_part" field (v: Timestamp) -> Float8 false |unit, _env| = dt_part::timestamp(unit, v, None);
    1171 "date_part" field (v: TimestampTz) -> Float8 true |unit, env| =
        dt_part::timestamp(unit, v, Some(&env.style.zone));
    1172 "date_part" field (v: Interval) -> Float8 false |unit, _env| = dt_part::interval(unit, v);
    2020 "date_trunc" interval (v: Timestamp) -> Timestamp false |unit, _env| =
        dt_trunc::timestamp(unit, v, None).map(Some);
    1217 "date_trunc" interval (v: TimestampTz) -> TimestampTz true |unit, env| =
        dt_trunc::timestamp(unit, v, Some(&env.style.zone)).map(Some);
    1218 "date_trunc" interval (v: Interval) -> Interval false |unit, _env| =
        dt_trunc::interval(unit, v).map(Some);
};
