//! Time zones against Postgres 17 (AC-208): in each zone, the offset and
//! abbreviation at an instant, and the instant a local time names, on both
//! sides of the zone's changes and far outside them. `fixtures/tz.tsv`
//! holds Postgres's answers for some zones, so the check runs without it;
//! `PSCALE_RECORD=1` with `PSCALE_PG17` records them again. With
//! `--ignored` and `PSCALE_PG17`, every zone is compared.

mod common;

use std::fmt::Write as _;

use common::pg;
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::Rng;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tz.tsv");
/// Zones of each kind: rules that go on, that ended, south of the equator,
/// negative daylight time, a day skipped, half hours, and POSIX strings.
const RECORDED: &[&str] = &[
    "GMT",
    "UTC",
    "America/New_York",
    "Europe/London",
    "Europe/Dublin",
    "Europe/Moscow",
    "Asia/Kolkata",
    "Asia/Gaza",
    "Asia/Tokyo",
    "Australia/Lord_Howe",
    "Australia/Sydney",
    "Africa/Casablanca",
    "Africa/Monrovia",
    "America/Sao_Paulo",
    "America/Nuuk",
    "Antarctica/Troll",
    "Pacific/Apia",
    "Pacific/Kwajalein",
    "EST5EDT",
    "EST",
    "Etc/GMT-14",
    "FOO5BAR",
    "XXX-3:30YYY,J60/0,300/3",
    "AAA3BBB,M10.3.0/0,M3.3.0/0",
    "<+07>-7:15",
    "QQQ0RRR-1,0/0,J365/25",
];

/// Instants of a zone: its changes in 1900 to 2100, a second and an hour
/// around them, and random ones in 4700 BC to 200000 AD.
fn instants(zone: Zone, seed: u64) -> Vec<i64> {
    let (from, to) = (-2_208_988_800i64, 4_102_444_800i64);
    let mut rng = Rng::new(seed);
    let mut changes = Vec::new();
    let mut t = from;
    let mut was = zone.at(t);
    while t < to {
        let next = t + 14 * 86_400;
        let is = zone.at(next);
        if is != was {
            let (mut lo, mut hi) = (t, next);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if zone.at(mid) == was {
                    lo = mid
                } else {
                    hi = mid
                }
            }
            changes.push(hi);
        }
        (t, was) = (next, is);
    }
    let mut all = vec![i64::from(i32::MIN), 0, 946_684_800];
    for _ in 0..12 {
        if !changes.is_empty() {
            let at = rng.pick(&changes);
            let offset = i64::from(zone.offset_at(at));
            for near in [0, offset, i64::from(zone.offset_at(at - 1))] {
                all.extend([-3601, -1, 0, 1, 1800, 3600].map(|d| at + near + d));
            }
        }
        all.push(from + rng.below((to - from) as u64) as i64);
        all.push(-200_000_000_000 + rng.below(6_000_000_000_000) as i64);
    }
    all
}

fn ours(zone: Zone, at: &[i64]) -> Vec<String> {
    let line = |&t: &i64| {
        let (is, local) = (zone.at(t), zone.of_local(t));
        let utc = t - i64::from(local.offset);
        format!("{t} {} {} {utc}", is.offset, is.abbreviation)
    };
    at.iter().map(line).collect()
}

fn theirs(conn: &str, zones: &[(&str, Vec<i64>)]) -> Vec<Vec<String>> {
    let mut sql = String::new();
    for (name, at) in zones {
        let list: Vec<String> = at.iter().map(i64::to_string).collect();
        let _ = writeln!(
            sql,
            "SET TIME ZONE '{name}';\n\
             SELECT string_agg(concat_ws(' ', t, extract(timezone FROM u)::int, to_char(u, 'TZ'), \
             extract(epoch FROM (u AT TIME ZONE 'UTC')::timestamptz)::bigint), '|' ORDER BY i)\n\
             FROM (SELECT i, t, '1970-01-01 00:00:00+00'::timestamptz + make_interval(secs => t) u \
             FROM unnest(array[{}]::bigint[]) WITH ORDINALITY x(t, i)) q;",
            list.join(",")
        );
    }
    let out = pg::run(conn, &sql);
    let lines = out.lines().filter(|l| !l.is_empty() && *l != "SET");
    lines
        .map(|l| l.split('|').map(str::to_owned).collect())
        .collect()
}

fn compare(zones: &[(&str, Vec<i64>)], want: &[Vec<String>]) {
    assert_eq!(zones.len(), want.len());
    let mut wrong = Vec::new();
    for ((name, at), want) in zones.iter().zip(want) {
        let got = ours(Zone::named(name.as_bytes()).expect("a zone"), at);
        assert_eq!(got.len(), want.len(), "{name}");
        let differ = got.iter().zip(want).filter(|(g, w)| g != w);
        wrong.extend(differ.map(|(g, w)| format!("{name}: {g}, Postgres {w}")));
    }
    let n = wrong.len();
    wrong.truncate(30);
    assert!(wrong.is_empty(), "{n} differ:\n{}", wrong.join("\n"));
}

fn with_instants(names: Vec<&'static str>) -> Vec<(&'static str, Vec<i64>)> {
    let zone = |n: &str| Zone::named(n.as_bytes()).unwrap_or_else(|| panic!("no zone {n}"));
    let all = names.into_iter().enumerate();
    all.map(|(i, n)| (n, instants(zone(n), i as u64))).collect()
}

#[test]
fn zones_match_recorded_postgres() {
    if std::env::var_os("PSCALE_RECORD").is_some() {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
        let zones = with_instants(RECORDED.to_vec());
        let mut file = String::from(
            "# Recorded from Postgres 17 by crates/exec/tests/tz_oracle.rs (PSCALE_RECORD=1): zone, then\n\
             # `t offset abbreviation utc` each: how clocks stood at t, and when they showed t.\n",
        );
        for ((name, _), lines) in zones.iter().zip(theirs(&conn, &zones)) {
            let _ = writeln!(file, "{name}\t{}", lines.join("|"));
        }
        std::fs::write(FIXTURE, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(FIXTURE).expect("fixtures/tz.tsv: PSCALE_RECORD=1");
    let lines = file.lines().filter(|l| !l.starts_with('#'));
    let (mut zones, mut want) = (Vec::new(), Vec::new());
    for (name, answers) in lines.filter_map(|l| l.split_once('\t')) {
        let answers: Vec<String> = answers.split('|').map(str::to_owned).collect();
        let t = |a: &String| a.split(' ').next().and_then(|t| t.parse().ok());
        zones.push((name, answers.iter().filter_map(t).collect::<Vec<i64>>()));
        want.push(answers);
    }
    assert_eq!(zones.len(), RECORDED.len(), "record again");
    compare(&zones, &want);
}

#[test]
#[ignore = "needs Postgres 17: PSCALE_PG17"]
fn every_zone_matches_live_postgres() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let zones = with_instants(Zone::names().collect());
    for part in zones.chunks(50) {
        compare(part, &theirs(&conn, part));
    }
}
