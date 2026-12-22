//! `pg_timezone_names` and `pg_timezone_abbrevs`: how each zone's clocks
//! stand as the transaction starts.

use crate::batch::Column;
use crate::error::{ExecError, Result};
use crate::scalar::eval::Env;
use crate::scalar::tz::{Local, Zone};
use crate::scalar::{unix_seconds, zone_abbrevs};
use crate::types::{Datum, Interval, SqlType};

pub(super) static NAMES: [(&str, SqlType); 4] = [
    ("name", SqlType::TEXT),
    ("abbrev", SqlType::TEXT),
    ("utc_offset", SqlType::INTERVAL),
    ("is_dst", SqlType::BOOL),
];

pub(super) static ABBREVS: [(&str, SqlType); 3] = [
    ("abbrev", SqlType::TEXT),
    ("utc_offset", SqlType::INTERVAL),
    ("is_dst", SqlType::BOOL),
];

/// Seconds since 1970 at the transaction's start.
fn now(env: &Env<'_>) -> Result<i64> {
    let now = (env.now).ok_or_else(|| ExecError::unsupported("the time of the transaction"))?;
    Ok(unix_seconds(now))
}

fn offset(seconds: i32) -> Datum {
    Datum::Interval(Interval {
        micros: i64::from(seconds) * 1_000_000,
        ..Interval::default()
    })
}

fn push(out: &mut [Column], row: &[Datum]) -> Result<()> {
    out.iter_mut().zip(row).try_for_each(|(c, d)| c.push(d))
}

pub(super) fn names(
    at: &mut usize,
    out: &mut [Column],
    room: usize,
    env: &Env<'_>,
) -> Result<usize> {
    let now = now(env)?;
    let mut n = 0;
    for name in Zone::names().skip(*at).take(room) {
        n += 1;
        let Some(zone) = Zone::named(name.as_bytes()) else {
            return Err(ExecError::unsupported(format!("time zone {name}")));
        };
        let Local {
            offset: east,
            dst,
            abbreviation,
        } = zone.at(now);
        push(
            out,
            &[
                Datum::Text(name.into()),
                Datum::Text(abbreviation.into()),
                offset(east),
                Datum::Bool(dst),
            ],
        )?;
    }
    *at += n;
    Ok(n)
}

pub(super) fn abbrevs(
    at: &mut usize,
    out: &mut [Column],
    room: usize,
    env: &Env<'_>,
) -> Result<usize> {
    let now = now(env)?;
    let mut n = 0;
    for (abbrev, east, dst) in zone_abbrevs(now).skip(*at).take(room) {
        n += 1;
        push(
            out,
            &[Datum::Text(abbrev.into()), offset(east), Datum::Bool(dst)],
        )?;
    }
    *at += n;
    Ok(n)
}
