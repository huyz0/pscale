//! Intervals and times put together from the words their input knows, right
//! and wrong, against recorded answers of Postgres 17 (AC-201).

mod common;

use common::recorded::{self, Session};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::tz::Zone;
use pscale_exec::scalar::{IntervalStyle, Style};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType};

fn typed(s: &str, ty: SqlType) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(ty)
}

const UNITS: &[&str] = &[
    "year",
    "years",
    "y",
    "mon",
    "mons",
    "month",
    "days",
    "day",
    "d",
    "h",
    "hours",
    "min",
    "m",
    "sec",
    "s",
    "ms",
    "us",
    "week",
    "decade",
    "century",
    "mil",
    "microsecond",
];

/// A number as a field of an interval has it.
fn number(rng: &mut Rng) -> String {
    let sign = rng.pick(&["", "", "", "-", "+"]);
    let n = match rng.below(8) {
        0 => rng.next_u64() >> (1 + rng.below(40)),
        1 | 2 => rng.below(3_000),
        _ => rng.below(40),
    };
    let fraction = match rng.below(5) {
        0 => format!(".{}", rng.below(1_000)),
        1 if rng.chance(3) => ".".into(),
        1 => rng
            .pick(&[".5", ".0000005", ".4999995", ".9999999", ".000001"])
            .into(),
        _ => String::new(),
    };
    format!("{sign}{n}{fraction}")
}

fn clock(rng: &mut Rng) -> String {
    let (h, m, s) = (rng.below(26), rng.below(62), rng.below(62));
    match rng.below(8) {
        0 => format!("{h}:{m}"),
        1 => format!("{h:02}:{m:02}"),
        2 => format!("{h:02}:{m:02}:{s:02}.{}", rng.below(10_000_000)),
        3 => format!("{m:02}:{s:02}.{}", rng.below(1_000)),
        4 => format!("{:02}:{m}:{s}", rng.below(2_000)),
        _ => format!("{h:02}:{m:02}:{s:02}"),
    }
}

/// As `interval_out` writes one, or nearly.
fn written(rng: &mut Rng) -> String {
    let sign = |rng: &mut Rng| rng.pick(&["", "", "-", "+"]);
    let mut out = Vec::new();
    for units in [["year", "years"], ["mon", "mons"], ["day", "days"]] {
        if rng.chance(2) {
            out.push(format!(
                "{}{} {}",
                sign(rng),
                rng.below(400),
                rng.pick(&units)
            ));
        }
    }
    if out.is_empty() || rng.chance(2) {
        out.push(format!("{}{}", sign(rng), clock(rng)));
    }
    if rng.chance(12) {
        out.reverse();
    }
    out.join(" ")
}

fn iso(rng: &mut Rng) -> String {
    let mut out = String::from("P");
    let part = |rng: &mut Rng, units: &[&str], out: &mut String| {
        for u in units {
            if rng.chance(3) {
                *out += &number(rng);
                *out += u;
            }
        }
    };
    if rng.chance(8) {
        return format!(
            "P{:04}-{:02}-{:02}T{}",
            rng.below(3_000),
            rng.below(14),
            rng.below(32),
            clock(rng)
        );
    }
    part(rng, &["Y", "M", "W", "D"], &mut out);
    if rng.chance(2) {
        out.push('T');
        part(rng, &["H", "M", "S"], &mut out);
    }
    if rng.chance(15) {
        out += rng.pick(&["1", "-", "Y", "T", " "]);
    }
    out
}

fn interval(rng: &mut Rng) -> String {
    match rng.below(4) {
        0 => return written(rng),
        1 => return iso(rng),
        _ => {}
    }
    let mut out = Vec::new();
    if rng.chance(8) {
        out.push("@".to_string());
    }
    for _ in 0..1 + rng.below(4) {
        out.push(match rng.below(12) {
            0 => number(rng),
            1 => format!("{}{}", rng.pick(&["", "-", "+"]), clock(rng)),
            2 => format!(
                "{}{}-{}",
                rng.pick(&["", "-"]),
                rng.below(90),
                rng.below(14)
            ),
            3 => format!("{}{}", number(rng), rng.pick(UNITS)),
            _ => format!("{} {}", number(rng), rng.pick(UNITS)),
        });
    }
    if rng.chance(6) {
        out.push(
            rng.pick(&["ago", "ago", "and", "at", "tomorrow", "infinity", "dow"])
                .into(),
        );
    }
    out.join(rng.pick(&[" ", " ", " ", "  "]))
}

/// A time of day, some with a date or a zone, as fields in any order.
fn time(rng: &mut Rng, with_date: bool) -> String {
    let date = |rng: &mut Rng| {
        let (y, m, d) = (1_700 + rng.below(500), 1 + rng.below(13), 1 + rng.below(31));
        match rng.below(8) {
            0 => format!("{y:04}{m:02}{d:02}"),
            1 => format!("{m}/{d}/{y}"),
            2 => format!("{} {d}, {y}", rng.pick(&["Jan", "february", "SEPT", "Dec"])),
            3 => format!("J{}", 2_300_000 + rng.below(200_000)),
            4 => format!("{y:04}.{:03}", rng.below(400)),
            _ => format!("{y:04}-{m:02}-{d:02}"),
        }
    };
    let mut out = Vec::new();
    if with_date || rng.chance(4) {
        out.push(date(rng));
    }
    out.push(match rng.below(10) {
        0 => format!("{:06}", rng.below(250_000)),
        1 => format!("{:04}", rng.below(2_500)),
        2 => format!("{:06}.{}", rng.below(250_000), rng.below(1_000)),
        3 => format!("T{}", clock(rng)),
        4 => format!(
            "h {} m {} s {}",
            rng.below(25),
            rng.below(61),
            rng.below(61)
        ),
        5 => rng.pick(&["allballs", "noon", "04:05:06.789"]).to_string(),
        _ => clock(rng),
    });
    if rng.chance(5) {
        out.push(rng.pick(&["am", "PM", "bc", "AD"]).into());
    }
    if rng.chance(2) {
        out.push(match rng.below(5) {
            0 => format!("{}{}", rng.pick(&["+", "-"]), rng.below(17)),
            1 => format!(
                "{}{:02}:{:02}",
                rng.pick(&["+", "-"]),
                rng.below(17),
                rng.below(62)
            ),
            2 => format!("{}{:04}", rng.pick(&["+", "-"]), rng.below(1_700)),
            3 => rng
                .pick(&["America/New_York", "Asia/Kolkata", "Nowhere/None"])
                .into(),
            _ => rng
                .pick(&["Z", "utc", "EST", "PDT", "zulu", "MSK", "at", "on", "dst"])
                .into(),
        });
    }
    if rng.chance(20) {
        let last = out.len() as u64;
        let (a, b) = (rng.below(last) as usize, rng.below(last) as usize);
        out.swap(a, b);
    }
    out.join(rng.pick(&[" ", " ", " ", "", "T"]))
}

fn sessions(seed: u64, n: usize) -> Vec<Session> {
    let mut rng = Rng::new(seed);
    let styles = [
        ("postgres", IntervalStyle::Postgres),
        ("sql_standard", IntervalStyle::SqlStandard),
        ("postgres_verbose", IntervalStyle::Verbose),
        ("iso_8601", IntervalStyle::Iso),
    ];
    let all = styles
        .into_iter()
        .zip(["UTC", "America/New_York", "Asia/Kolkata", "Europe/London"]);
    let mut out = Vec::new();
    for ((name, interval_style), zone) in all {
        let mut cases = Vec::new();
        for _ in 0..n {
            cases.push(typed(&interval(&mut rng), SqlType::INTERVAL));
            if rng.chance(2) {
                cases.push(typed(&time(&mut rng, false), SqlType::TIME));
                cases.push(typed(&time(&mut rng, false), SqlType::TIMETZ));
                cases.push(typed(&time(&mut rng, true), SqlType::TIMESTAMPTZ));
                cases.push(typed(&time(&mut rng, true), SqlType::TIMESTAMP));
            }
        }
        out.push(Session {
            set: format!("SET IntervalStyle = {name}; SET TimeZone = '{zone}'; "),
            style: Style {
                interval: interval_style,
                zone: Zone::named(zone.as_bytes()).expect("a zone"),
                ..Style::default()
            },
            cases,
        });
    }
    out
}

/// A zone as POSIX writes one: a name and an offset, some with a second
/// name and the days it begins and ends.
fn posix(rng: &mut Rng) -> String {
    let name = |rng: &mut Rng| -> String {
        rng.pick(&[
            "FOO", "BAR", "ABCDE", "<+03>", "<-0330>", "<A1>", "XY", "<", "Q1W",
        ])
        .into()
    };
    let usual = |rng: &mut Rng| -> String { rng.pick(&["FOO", "BAR", "<+03>", "WXYZ"]).into() };
    let offset = |rng: &mut Rng| {
        let sign = rng.pick(&["", "", "-", "+"]);
        match rng.below(6) {
            0 => format!("{sign}{}:{:02}", rng.below(15), rng.below(60)),
            1 => format!(
                "{sign}{}:{}:{}",
                rng.below(15),
                rng.below(62),
                rng.below(62)
            ),
            2 => format!("{sign}{}", rng.below(30)),
            _ => format!("{sign}{}", rng.below(14)),
        }
    };
    let day = |rng: &mut Rng| {
        let day = match rng.below(7) {
            0 => format!("J{}", rng.below(368)),
            1 => format!("{}", rng.below(367)),
            2 => rng
                .pick(&["J60", "J59", "59", "60", "0", "J1", "J365", "365"])
                .into(),
            3 => format!("M{}.{}.{}", rng.below(14), rng.below(7), rng.below(8)),
            _ => format!(
                "M{}.{}.{}",
                1 + rng.below(12),
                1 + rng.below(5),
                rng.below(7)
            ),
        };
        match rng.below(5) {
            0 => format!("{day}/{}", rng.below(30)),
            1 => format!("{day}/{}:{:02}", rng.below(170), rng.below(60)),
            2 => format!("{day}/-{}", rng.below(26)),
            _ => day,
        }
    };
    let mut out = if rng.chance(6) { name(rng) } else { usual(rng) };
    if !rng.chance(25) {
        out += &offset(rng);
    }
    if rng.chance(5) {
        return out;
    }
    out += &if rng.chance(8) { name(rng) } else { usual(rng) };
    if rng.chance(3) {
        out += &offset(rng);
    }
    if !rng.chance(8) {
        out += &format!(",{},{}", day(rng), day(rng));
    }
    if rng.chance(20) {
        out += rng.pick(&[",", " ", "/2", "x", ",J1"]);
    }
    out
}

/// What clocks show in made-up zones, and when they showed it.
fn zoned(seed: u64, n: usize) -> Vec<Expr> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    for _ in 0..n {
        let zone = posix(&mut rng);
        for i in 0..6 {
            let year = [1_890 + rng.below(250), 1 + rng.below(9_000)][usize::from(i == 5)];
            let at = format!(
                "{year:04}-{:02}-{:02} {:02}:{:02}:00",
                1 + rng.below(12),
                1 + rng.below(28),
                rng.below(24),
                rng.below(60)
            );
            let oid = [1159, 2069][i % 2];
            let func = Func::by_oid(oid).expect("in the table");
            let args = vec![
                typed(&zone, SqlType::TEXT),
                typed(&at, SqlType::of(func.args()[1])),
            ];
            out.push(Expr::Func { func, args });
        }
    }
    out
}

#[test]
fn made_up_zones_are_as_recorded() {
    recorded::check("time_zones", &zoned(5, 500));
}

/// The same over others: `PSCALE_FUZZ_SEEDS=<n>` of 5,000 zones each.
#[test]
#[ignore = "needs a Postgres 17 in PSCALE_PG17"]
fn made_up_zones_are_as_a_live_postgres_has_them() {
    let conn = common::pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let seeds = std::env::var("PSCALE_FUZZ_SEEDS").ok();
    let seeds = seeds.and_then(|s| s.parse().ok()).unwrap_or(1);
    for seed in 0..seeds {
        recorded::check_live(&conn, &zoned(100 + seed, 5_000));
    }
}

#[test]
fn words_of_time_are_read_as_recorded() {
    recorded::check_in("time_words", &sessions(1, 700));
}

/// The same over other words: `PSCALE_FUZZ_SEEDS=<n>` of 20,000 or so each.
#[test]
#[ignore = "needs a Postgres 17 in PSCALE_PG17"]
fn words_of_time_are_read_as_by_a_live_postgres() {
    let conn = common::pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let seeds = std::env::var("PSCALE_FUZZ_SEEDS").ok();
    let seeds = seeds.and_then(|s| s.parse().ok()).unwrap_or(1);
    for seed in 0..seeds {
        recorded::check_live_in(&conn, &sessions(100 + seed, 1_700));
    }
}
