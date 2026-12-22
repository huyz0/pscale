//! `(a, b) OVERLAPS (c, d)`, over times, or a time and an interval from it.

use super::{Entry, Run};
use crate::error::Result;
use crate::scalar::dt_trunc::overlaps;
use crate::scalar::eval::Env;
use crate::scalar::{time, timestamptz};
use crate::types::{Datum, TypeKind};

/// The end of a span of time: `end`, or an interval from `start`.
fn end(start: &Datum, end: &Datum, env: &Env<'_>) -> Result<Datum> {
    let Datum::Interval(v) = end else {
        return Ok(end.clone());
    };
    Ok(match start {
        Datum::Time(t) => Datum::Time(time::time_add(*t, *v)?),
        Datum::Timestamp(t) => Datum::Timestamp(timestamptz::add(*t, *v, None)?),
        Datum::TimestampTz(t) => {
            Datum::TimestampTz(timestamptz::add(*t, *v, Some(&env.style.zone))?)
        }
        _ => Datum::Null,
    })
}

/// A time as a number that orders as its type does.
fn key(d: &Datum) -> Option<i128> {
    match d {
        Datum::Time(t) | Datum::Timestamp(t) | Datum::TimestampTz(t) => Some((*t).into()),
        // A key's top bits are of the time: none is lost.
        Datum::TimeTz(t) => Some(t.key() as i128),
        _ => None,
    }
}

fn run(args: &[Datum], env: &Env<'_>) -> Result<Datum> {
    let span = |i: usize| -> Result<_> {
        let to = end(&args[i], &args[i + 1], env)?;
        Ok((key(&args[i]), key(&to)))
    };
    Ok(overlaps(span(0)?, span(2)?).map_or(Datum::Null, Datum::Bool))
}

const fn entry(oid: u32, args: &'static [TypeKind; 4], stable: bool) -> Entry {
    Entry {
        oid,
        name: "overlaps",
        args,
        ret: TypeKind::Bool,
        stable,
        run: Run::Nulls(run),
    }
}

use TypeKind::{Interval as V, Time as T, TimeTz as Z, Timestamp as S, TimestampTz as U};

pub(super) static TABLE: &[Entry] = &[
    entry(1271, &[Z, Z, Z, Z], false),
    entry(1304, &[U, U, U, U], false),
    entry(1305, &[U, V, U, V], true),
    entry(1306, &[U, U, U, V], true),
    entry(1307, &[U, V, U, U], true),
    entry(1308, &[T, T, T, T], false),
    entry(1309, &[T, V, T, V], false),
    entry(1310, &[T, T, T, V], false),
    entry(1311, &[T, V, T, T], false),
    entry(2041, &[S, S, S, S], false),
    entry(2042, &[S, V, S, V], false),
    entry(2043, &[S, S, S, V], false),
    entry(2044, &[S, V, S, S], false),
];
