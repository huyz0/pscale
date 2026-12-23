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

#[cfg(test)]
mod tests {
    use super::*;

    /// All rows of `fill`, a few at a time.
    fn rows(
        fill: impl Fn(&mut usize, &mut [Column], usize, &Env<'_>) -> Result<usize>,
        types: &[(&str, SqlType)],
        now: i64,
    ) -> Vec<Vec<Datum>> {
        let env = Env {
            now: Some(now),
            ..Env::default()
        };
        let column = |(_, ty): &(&str, SqlType)| Column::with_capacity(*ty, 8).unwrap();
        let mut out: Vec<Column> = types.iter().map(column).collect();
        let mut at = 0;
        for _ in 0..1000 {
            let before = at;
            let n = fill(&mut at, &mut out, 7, &env).unwrap();
            assert_eq!(at, before + n);
            if n == 0 {
                break;
            }
        }
        (0..at)
            .map(|i| out.iter().map(|c| c.datum(i)).collect())
            .collect()
    }

    /// Each is given once, as its clocks stand at the time asked about.
    #[test]
    fn zones_are_as_their_clocks_stand() {
        // 2024-02-29 and half a year later.
        const WINTER: i64 = 762_480_000_123_456;
        const SUMMER: i64 = WINTER + 183 * 86_400_000_000;
        for (now, hours, dst, abbrev) in [(WINTER, -5, false, "EST"), (SUMMER, -4, true, "EDT")] {
            let names = rows(names, &NAMES, now);
            let text = |s: &str| Datum::Text(s.into());
            let is = |r: &&Vec<Datum>| r[0] == text("America/New_York");
            let found: Vec<_> = names.iter().filter(is).collect();
            let row = vec![
                text("America/New_York"),
                text(abbrev),
                offset(hours * 3600),
                Datum::Bool(dst),
            ];
            assert_eq!(found, [&row]);
            assert_eq!(names.len(), Zone::names().count());
            let abbrevs = rows(abbrevs, &ABBREVS, now);
            assert_eq!(abbrevs.len(), zone_abbrevs(unix_seconds(now)).count());
        }
        assert!(names(&mut 0, &mut [], 1, &Env::default()).is_err());
    }
}
