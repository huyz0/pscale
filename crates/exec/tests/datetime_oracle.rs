//! Date and timestamp input and output against Postgres 17: generated
//! strings, read as `date` and `timestamp` under several `DateStyle`
//! settings, compared with what Postgres answered. The answers are stored
//! in `fixtures/datetime.tsv`, so the check runs without Postgres;
//! `PSCALE_RECORD=1` with `PSCALE_PG17` re-records them. With `--ignored`
//! and `PSCALE_PG17`, `PSCALE_FUZZ_SEEDS` more seeds run live.

mod common;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use common::pg;
use pscale_exec::scalar::datetime::{DateOrder, DateOutput, DateStyle};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/datetime.tsv");

/// `DateStyle` values: every output style, every input order.
const STYLES: [(&str, DateOutput, DateOrder); 8] = [
    ("ISO, MDY", DateOutput::Iso, DateOrder::Mdy),
    ("ISO, DMY", DateOutput::Iso, DateOrder::Dmy),
    ("ISO, YMD", DateOutput::Iso, DateOrder::Ymd),
    ("Postgres, MDY", DateOutput::Postgres, DateOrder::Mdy),
    ("Postgres, DMY", DateOutput::Postgres, DateOrder::Dmy),
    ("SQL, MDY", DateOutput::Sql, DateOrder::Mdy),
    ("SQL, DMY", DateOutput::Sql, DateOrder::Dmy),
    ("German, DMY", DateOutput::German, DateOrder::Dmy),
];

/// Inputs written out, each for a rule of `DecodeDateTime`.
const FIXED: &[&str] = &[
    "1999-01-08",
    "1/8/1999",
    "1/18/1999",
    "18/1/1999",
    "01/02/03",
    "19990108",
    "990108",
    "1999.008",
    "J2451187",
    "January 8, 99 BC",
    "99-Jan-08",
    "1999-Jan-08",
    "08-Jan-99",
    "Jan-08-99",
    "08 Jan 1999",
    "1999 Jan 08",
    "Jan 08 1999",
    "1999-01-08 04:05:06",
    "1999-01-08 04:05:06.789",
    "1999-01-08T04:05:06",
    "1999-01-08 040506",
    "19990108T040506",
    "19990108 040506.789",
    "Fri Jan 08 04:05:06 1999 PST",
    "1999-01-08 04:05:06 -8:00",
    "1999-01-08 04:05:06 America/New_York",
    "1999-01-08 04:05 PM",
    "1999-01-08 12:05 AM",
    "1999-01-08 13:05 PM",
    "1999-01-08 24:00:00",
    "1999-01-08 24:00:01",
    "1999-01-08 23:59:60",
    "1999-01-08 allballs",
    "epoch",
    "infinity",
    "-infinity",
    "+infinity",
    "2000-02-29",
    "1900-02-29",
    "0001-01-01 BC",
    "0000-01-01",
    "4714-11-24 BC",
    "4714-11-23 BC",
    "5874897-12-31",
    "5874898-01-01",
    "294276-12-31 23:59:59",
    "294277-01-01",
    "Feb 30 2000",
    "13/13/2000",
    "2000-13-01",
    "2000-01-32",
    "j 2451187",
    "julian 2451187.5",
    "2451187 jd",
    "1999-01-08 t 040506",
    "1999-01-08 04:05:06 met dst",
    "1999-01-08 04:05:06 pst dst",
    "1999-01-08 04:05:06 dst",
    "1999-01-08 GMT+8",
    "1999-01-08 EST5EDT",
    "1999-01-08 zulu",
    "1999-01-08 z",
    "1999-01-08 04:05:06+16",
    "1999-01-08 04:05:06+15:59",
    "garbage",
    "1999-01-08 garbage",
    "",
    " ",
    "1999--01-08",
    "y1999m01d08",
    "1999-01-08 on",
    "at 1999-01-08",
    "2001-02-03 04:05:06.1234567",
    "1999-008",
    "99.008",
    "Wed 1999-01-08",
    "1999-01-08 Thursday",
    "1999-01-08 04:05:06-0800",
    "040506 1999-01-08",
    "8 1 99",
    "8.1.99",
    "99 1 8",
    "1 8 1999 bc",
    "J2451187-05",
    "j2451187+05:30",
    "J-1",
    "J2451187 04:05:06",
    "1999-01-08 04:05:06 MSK",
    "1999-01-08 04:05:06 amst",
    "1999-01-08 EST5EDT,M3.2.0,M11.1.0",
    "1999-01-08 EST5EDT,M3.2.0/2,M11.1.0/2:30:00",
    "1999-01-08 <+03>-3",
    "1999-01-08 <+0330>-3:30<+0430>,J79/24,J263/24",
    "1999-01-08 EST5EDT,60,300",
    "1999-01-08 EST5EDT,J60,J300,",
    "1999-01-08 EST5EDT;M3.2.0,M11.1.0",
    "1999-01-08 EST5EDT4,M3.2.0,M11.1.0",
    "1999-01-08 EST5EDT,M13.2.0,M11.1.0",
    "1999-01-08 EST5EDT,M3.6.0,M11.1.0",
    "1999-01-08 EST5EDT,M3.2.7,M11.1.0",
    "1999-01-08 EST5EDT,J0,J300",
    "1999-01-08 EST5EDT,366,300",
    "1999-01-08 EST5EDT,X3,300",
    "1999-01-08 EST5EDT,M3.2.0",
    "1999-01-08 EST5EDT,M3.2,M11.1.0",
    "1999-01-08 <+03",
    "1999-01-08 <>3",
    "1999-01-08 FOO5BAR",
    "1999-01-08 FOO5:30:61",
    "1999-01-08 Europe/London America/New_York",
    "1999-01-08 America/New_York 04:05",
    "1999-01-08 0405",
    "1999-01-08 040506.5",
    "1999-01-08 04:05:06.5.5",
    "1999-01-08 04:05:06 +05 +06",
    "1999-01-08 04:05:06 pst +05",
    "1999-01-08 PM",
    "1999-01-08 04:05 PM PM",
    "1999-01-08 04:05 AM 05:06",
    "99999999999-01-01",
    "1999-01-08 99999999999:00",
    "1999-01-08 04:05:99999999999",
    "1999-01-08 04:05:06.",
    "1999.008.5",
    "1999-01-08 04:05:06 + 05",
    "1999-01-08 t",
    "1999-01-08 04:05:06 z05",
    "2000-01-08 1999",
    "1999 01 08 04",
    "1999-01-08 04:05:06 1999",
    "1999-01-08 04:05:06 bc",
    "1999-01-08 04:05:06 ad ad",
    "1999-01-08 Jan",
    "1999 Jan Feb 08",
    "Thu Fri 1999-01-08",
    "1999-01-08 040506.789-08",
    "19990108040506",
    "1999010804",
    "1999-01-08 04:05:06.789+05:30:15",
    "1999-01-08 04:05:06+0530",
    "1999-01-08 04:05:06+053015",
    "1999-01-08 04:05:06+5:30:15:01",
    "1999-01-08 04:05:06 -9999999999",
    "1999-01-08 04:05:06 +",
    "1999-01-08 04:05:06 2.5",
    "1999-01-08 2.5.6",
    "1.2.3.4",
    "1999-01-08 04:05:06 allballs",
    "1999-01-08 epoch",
    "infinity 1999",
    "1999-01-08 j",
    "1999-01-08 jx",
    "-1999-01-08",
    "1999-01-08 -04:05",
    "1999-01-08 040506.5 pst",
    "1999-01-08 04:05:06 ISO",
    "1999-01-08 04 05",
    "1999 08",
    "08",
    "1999-01-08 123",
    "1999-01-08 12345",
    "1999-01-08 1234567",
];

/// One generated input: up to five fields from date/time vocabulary.
fn generated(rng: &mut Rng) -> String {
    const WORDS: &[&str] = &[
        "jan",
        "February",
        "mar",
        "sept",
        "December",
        "mon",
        "friday",
        "bc",
        "ad",
        "am",
        "pm",
        "t",
        "j",
        "allballs",
        "epoch",
        "infinity",
        "pst",
        "est",
        "met",
        "dst",
        "utc",
        "gmt",
        "z",
        "europe/paris",
        "america/new_york",
        "gmt+8",
        "est5edt",
        "on",
        "at",
        "foo",
        "y",
        "d",
    ];
    const SEPS: &[&str] = &[" ", " ", "-", "/", ".", ",", "T", ":", "+", "-", ""];
    let mut s = String::new();
    if rng.chance(2) {
        // A likely date: numeric or with a month name, then a time, zone
        // or keyword.
        let sep = rng.pick(&["-", "/", ".", " "]);
        let (y, m, d) = (
            rng.pick(&[1999, 99, 2000, 1, 70, 69, 12]),
            1 + rng.below(13),
            1 + rng.below(32),
        );
        match rng.below(4) {
            0 => {
                let _ = write!(s, "{y}{sep}{m}{sep}{d}");
            }
            1 => {
                let _ = write!(s, "{m}{sep}{d}{sep}{y}");
            }
            2 => {
                let _ = write!(
                    s,
                    "{d}{sep}{}{sep}{y}",
                    rng.pick(&["jan", "Feb", "march", "Sept", "dec"])
                );
            }
            _ => {
                let _ = write!(s, "{y:04}{m:02}{d:02}");
            }
        }
        if rng.chance(2) {
            let _ = write!(
                s,
                "{}{:02}:{:02}{}",
                rng.pick(&[" ", "T", " t "]),
                rng.below(25),
                rng.below(61),
                rng.pick(&["", ":59", ":60.5", ".25", " pm", " am"])
            );
        }
        if rng.chance(2) {
            s.push(' ');
            s.push_str(rng.pick(WORDS));
        }
        return s;
    }
    for i in 0..=rng.below(4) {
        if i > 0 {
            s.push_str(rng.pick(SEPS));
        }
        match rng.below(6) {
            0 => s.push_str(rng.pick(WORDS)),
            1 => {
                let digits = 1 + rng.below(8) as usize;
                for _ in 0..digits {
                    s.push(char::from(b'0' + rng.below(10) as u8));
                }
            }
            2 => {
                let _ = write!(
                    s,
                    "{}",
                    rng.pick(&[0, 1, 2, 8, 12, 13, 24, 29, 31, 32, 59, 60, 99])
                );
            }
            3 => {
                let _ = write!(
                    s,
                    "{}:{:02}{}",
                    rng.below(26),
                    rng.below(62),
                    rng.pick(&["", ":07", ":60", ".5", ":07.123456789"])
                );
            }
            4 => {
                let _ = write!(
                    s,
                    "{}-{}-{}",
                    rng.pick(&[1999, 99, 1, 2000, 10000]),
                    1 + rng.below(13),
                    1 + rng.below(32)
                );
            }
            _ => {
                let _ = write!(
                    s,
                    "{}{}",
                    rng.pick(&["+", "-"]),
                    rng.pick(&["8", "08:30", "0530", "16"])
                );
            }
        }
    }
    s
}

fn inputs(seed: u64, n: usize) -> Vec<String> {
    let mut rng = Rng::new(seed);
    let mut v: Vec<String> = if seed == 1 {
        FIXED.iter().map(|s| (*s).to_string()).collect()
    } else {
        Vec::new()
    };
    v.extend((0..n).map(|_| generated(&mut rng)));
    v
}

fn sql_type(t: &str) -> SqlType {
    if t == "date" {
        SqlType::DATE
    } else {
        SqlType::TIMESTAMP
    }
}

/// The executor's answer: the text of `'input'::type::text`, or the error.
fn ours(style: usize, ty: &str, input: &str) -> String {
    let (_, output, order) = STYLES[style];
    let env = Env {
        date_style: DateStyle { output, order },
        ..Env::default()
    };
    match ops::parse(input, sql_type(ty), &env) {
        Err(e) => format!("ERROR {}", e.state.code()),
        Ok(d) => {
            assert!(!matches!(d, Datum::Null));
            let mut s = String::new();
            ops::to_text(&d, env.date_style, &mut s);
            s
        }
    }
}

/// Postgres's answers, one per (style, type, input), in that order.
fn theirs(conn: &str, inputs: &[String]) -> Vec<String> {
    let mut script = String::from(pg::RUNNER);
    for (name, _, _) in STYLES {
        let _ = writeln!(script, "SET datestyle = {};", pg::quote(name));
        for ty in ["date", "timestamp"] {
            for s in inputs {
                let q = format!("SELECT {}::{ty}::text", pg::quote(s));
                let _ = writeln!(
                    script,
                    "SELECT '#';\nSELECT * FROM pg_temp.run({});",
                    pg::quote(&q)
                );
            }
        }
    }
    let mut answers: Vec<String> = Vec::new();
    for line in pg::run(conn, &script).lines() {
        if line == "#" {
            answers.push(String::new());
        } else if let Some(a) = answers.last_mut() {
            a.push_str(line);
        }
    }
    assert_eq!(answers.len(), inputs.len() * STYLES.len() * 2);
    answers
}

/// Compares every case; returns the differences.
fn compare(inputs: &[String], answers: &[String]) -> Vec<String> {
    let mut diffs = Vec::new();
    let mut k = 0;
    for (style, (name, _, _)) in STYLES.iter().enumerate() {
        for ty in ["date", "timestamp"] {
            for s in inputs {
                let got = ours(style, ty, s);
                if got != answers[k] {
                    diffs.push(format!(
                        "{name} {ty} {s:?}: postgres {:?}, pscale {got:?}",
                        answers[k]
                    ));
                }
                k += 1;
            }
        }
    }
    diffs
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t")
}

fn unesc(s: &str) -> String {
    s.replace("\\t", "\t").replace("\\\\", "\\")
}

#[test]
fn datetime_input_matches_recorded_postgres() {
    let inputs = inputs(1, 400);
    if std::env::var("PSCALE_RECORD").is_ok_and(|v| v == "1") {
        let answers = theirs(
            &pg::conninfo().expect("PSCALE_PG17 names a Postgres 17"),
            &inputs,
        );
        let mut file = String::from(
            "# Recorded from Postgres 17 by crates/exec/tests/datetime_oracle.rs (PSCALE_RECORD=1):\n# input<TAB>answers per DateStyle (date, then timestamp), tab-separated.\n",
        );
        for (i, s) in inputs.iter().enumerate() {
            let _ = write!(file, "{}", esc(s));
            for k in 0..STYLES.len() * 2 {
                let _ = write!(file, "\t{}", esc(&answers[k * inputs.len() + i]));
            }
            file.push('\n');
        }
        std::fs::write(FIXTURE, file).expect("fixture written");
    }
    let file = std::fs::read_to_string(FIXTURE)
        .expect("fixtures/datetime.tsv: record it with PSCALE_RECORD=1");
    let rows: BTreeMap<String, Vec<String>> = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let mut f = l.split('\t').map(unesc);
            (f.next().unwrap_or_default(), f.collect())
        })
        .collect();
    let mut answers = vec![String::new(); inputs.len() * STYLES.len() * 2];
    for (i, s) in inputs.iter().enumerate() {
        let row = rows
            .get(s)
            .unwrap_or_else(|| panic!("{s:?} not recorded: re-record"));
        assert_eq!(row.len(), STYLES.len() * 2);
        for (k, a) in row.iter().enumerate() {
            answers[k * inputs.len() + i] = a.clone();
        }
    }
    let diffs = compare(&inputs, &answers);
    assert!(
        diffs.is_empty(),
        "{} differ:\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}

#[test]
#[ignore = "needs PSCALE_PG17"]
#[expect(clippy::print_stderr, reason = "the fuzz run reports its size")]
fn datetime_input_matches_live_postgres() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let seeds: u64 = std::env::var("PSCALE_FUZZ_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let mut diffs = Vec::new();
    for seed in 2..2 + seeds {
        let inputs = inputs(seed, 400);
        diffs.extend(compare(&inputs, &theirs(&conn, &inputs)));
    }
    eprintln!("{} seeds of 400 inputs: {} differ", seeds, diffs.len());
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}
