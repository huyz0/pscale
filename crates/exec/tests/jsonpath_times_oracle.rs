//! Dates and times in `jsonpath`s, against recorded answers of Postgres 17:
//! what their methods read of strings, by templates too, how they convert
//! and compare, and what the `_tz` functions make of the session's zone
//! (AC-201).

mod common;

use common::pg;
use common::recorded::{self, Session, answers};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cast;
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType};

/// `jsonb_path_query_array` and its kin.
const FUNCS: [u32; 5] = [4007, 4008, 4005, 4009, 4010];
/// The same with the session's zone; the operator has none.
const ZONED: [u32; 4] = [1180, 2023, 1177, 2030];

fn call(oid: u32, doc: &str, path: &str, silent: bool) -> Expr {
    let read = |s: &str, ty| {
        let d = cast(&Datum::Text(s.into()), ty, &Env::default());
        Expr::lit(d.unwrap_or_else(|e| panic!("{s}: {e:?}")))
    };
    let mut args = vec![read(doc, SqlType::JSONB), read(path, SqlType::JSONPATH)];
    if oid != 4010 {
        args.extend([read("{}", SqlType::JSONB), Expr::lit(Datum::Bool(silent))]);
    }
    Expr::Func {
        func: Func::by_oid(oid).expect("a function"),
        args,
    }
}

fn session(zone: &str, cases: Vec<Expr>) -> Session {
    Session {
        set: format!("SET TimeZone = '{zone}'; "),
        style: Style {
            zone: Zone::named(zone.as_bytes()).expect("a zone"),
            ..Style::default()
        },
        cases,
    }
}

const ZONES: [&str; 5] = [
    "UTC",
    "America/New_York",
    "Asia/Kolkata",
    "Australia/Lord_Howe",
    "FOO5BAR",
];

const METHODS: [&str; 18] = [
    "datetime()",
    "date()",
    "time()",
    "time_tz()",
    "timestamp()",
    "timestamp_tz()",
    "time(0)",
    "time(3)",
    "time(9)",
    "time_tz(0)",
    "time_tz(2)",
    "timestamp(0)",
    "timestamp(4)",
    "timestamp(8)",
    "timestamp_tz(0)",
    "timestamp_tz(5)",
    "time(12345678901)",
    "timestamp_tz(2147483648)",
];

/// Strings that are times, nearly times, or none.
const TEXTS: [&str; 76] = [
    "2017-03-10",
    "2017-3-1",
    "17-03-10",
    "12017-03-10",
    "0001-01-01",
    "0000-01-01",
    "-2017-03-10",
    "+2017-03-10",
    " 2017-03-10",
    "2017-03-10  ",
    "2017- 3-10",
    "2017-03-32",
    "2017-02-29",
    "2016-02-29",
    "2017-13-01",
    "2017-00-10",
    "2017-10-00",
    "2017-03-10x",
    "2017/03/10",
    "20170310",
    "5874897-12-31",
    "5874898-01-01",
    "294276-12-31 23:59:59.999999",
    "294277-01-01 00:00:00",
    "294276-12-31 23:59:59 -5",
    "12:34:56",
    "12:34:56.7",
    "12:34:56.789",
    "12:34:56.123456",
    "12:34:56.1234567",
    "12:34:56.",
    "1:2:3",
    "24:00:00",
    "23:59:59.999999",
    "23:59:60",
    "23:60:00",
    "12:34",
    "12:34:56Z",
    "12:34:56z",
    "12:34:56+3",
    "12:34:56 +3",
    "12:34:56+03:10",
    "12:34:56-03:10",
    "12:34:56 -03:10",
    "12:34:56+0310",
    "12:34:56+15:59",
    "12:34:56+16",
    "12:34:56+03:60",
    "12:34:56.789 +05:30",
    "12:34:56 EST",
    "12:34:56 msk",
    "12:34:56EST",
    "12:34:56 Foo",
    "2017-03-10 12:34:56",
    "2017-03-10T12:34:56",
    "2017-03-10t12:34:56",
    "2017-03-10  12:34:56",
    "2017-03-10 12:34:56.789",
    "2017-03-10T12:34:56.789",
    "2017-03-10 12:34:56+3",
    "2017-03-10 12:34:56 +3:10",
    "2017-03-10T12:34:56-03:10",
    "2017-03-10T12:34:56.789-03:10",
    "2017-03-10 12:34:56.789Z",
    "2017-03-10T12:34:56 EST",
    "2017-03-10 12:34",
    "2017-04-02 02:15:00",
    "2017-03-12 02:30:00",
    "2017-11-05 01:30:00",
    "2017-11-05 01:30:00-04",
    "2017-11-05 01:30:00-05",
    "",
    " ",
    "x",
    "infinity",
    "now",
];

/// Templates, and what is read by them.
const BY: [(&str, &str); 82] = [
    ("dd.mm.yyyy", "10.03.2017"),
    ("dd.mm.yyyy", "10-03-2017"),
    ("dd.mm.yyyy", "10.03.2017 "),
    ("dd.mm.yyyy", "10.03.2017 1"),
    ("dd.mm.yyyy", "10.03."),
    ("dd.mm.yyyy", "32.03.2017"),
    ("dd.mm.yyyy", " 10.03.2017"),
    ("dd.mm.yyyy", "10. 03.2017"),
    ("dd.mm.yyyy", "x"),
    ("dd.mm.yyyy", ""),
    ("", "10.03.2017"),
    ("", ""),
    ("\"\"", "10.03.2017"),
    ("\"\"", ""),
    ("\"a\"", "a"),
    ("\"a\"", "b"),
    ("\"\u{e9}\"dd", "\u{e9}10"),
    ("\"\u{e9}\"dd", "e10"),
    ("dd\u{e9}mm", "10\u{e9}03"),
    ("dd_mm", "10_03"),
    ("dd\\\"mm", "10\"03"),
    ("dd\tmm", "10\t03"),
    ("yyyy-mm-dd\"T\"HH24:MI:SS", "2017-03-10T12:34:56"),
    ("yyyy-mm-dd\"T\"HH24:MI:SS", "2017-03-10t12:34:56"),
    ("yyyy-mm-dd\"\\\"\"HH24", "2017-03-10\"12"),
    ("dd-mm-yyyy HH24:MI TZH", "10-03-2017 12:34 +05"),
    ("dd-mm-yyyy HH24:MI TZH", "10-03-2017 12:34 05"),
    ("dd-mm-yyyy HH24:MI TZH", "10-03-2017 12:34 -05"),
    ("dd-mm-yyyy HH24:MI TZH", "10-03-2017 12:34"),
    ("dd-mm-yyyy HH24:MI TZH:TZM", "10-03-2017 12:34 -05:20"),
    ("dd-mm-yyyy HH24:MI TZH:TZM", "10-03-2017 12:34 -05:60"),
    ("dd-mm-yyyy HH24:MI TZM", "10-03-2017 12:34 20"),
    ("dd-mm-yyyy HH24:MI TZ", "10-03-2017 12:34 EST"),
    ("dd-mm-yyyy HH24:MI TZ", "10-03-2017 12:34 +05:30"),
    ("dd-mm-yyyy HH24:MI TZ", "10-03-2017 12:34 xyz"),
    ("dd-mm-yyyy HH24:MI OF", "10-03-2017 12:34 -5"),
    ("dd-mm-yyyy HH24:MI", "10-03-2017 12:34"),
    ("dd-mm-yyyy HH24:MI", "10-03-2017 24:34"),
    ("dd-mm-yyyy HH12:MI AM", "10-03-2017 12:34 pm"),
    ("dd-mm-yyyy HH12:MI AM", "10-03-2017 13:34 pm"),
    ("dd-mm-yyyy HH12:MI AM", "10-03-2017 11:34 xm"),
    ("dd-mm-yyyy TZH", "10-03-2017 +05"),
    ("TZH", "+05"),
    ("HH24:MI TZH", "12:34 +05"),
    ("HH24:MI TZH", "12:34 -16"),
    ("HH24:MI:SS", "12:34:56"),
    ("HH24:MI:SS", "12:34:56.7"),
    ("HH24:MI:SS.MS", "12:34:56.7"),
    ("HH24:MI:SS.US", "12:34:56.789012"),
    ("HH24:MI:SS.FF1", "12:34:56.78"),
    ("HH24:MI:SS.FF1", "12:34:56.7"),
    ("HH24:MI:SS.FF3", "12:34:56.789"),
    ("HH24:MI:SS.FF3TZH", "12:34:56.789+05"),
    ("HH24:MI:SS.FF6", "12:34:56.789012"),
    ("HH24MISSFF2", "12345678"),
    ("yyyy-mm-dd HH24:MI:SS.FF2", "2017-03-10 12:34:56.78"),
    ("yyyy-mm-dd HH24:MI:SS.FF2 TZH", "2017-03-10 12:34:56.78 +1"),
    ("SSSSS", "45296"),
    ("SSSSS", "86400"),
    ("yyyymmdd", "20170310"),
    ("yyyymmdd", "2017031"),
    ("yyyymmdd", "201703"),
    ("yy-mm-dd", "17-03-10"),
    ("yy-mm-dd", "70-03-10"),
    ("y,yyy-mm-dd", "2,017-03-10"),
    ("Month dd, yyyy", "March 10, 2017"),
    ("Mon dd, yyyy", "Foo 10, 2017"),
    ("Day dd, yyyy", "Monday 10, 2017"),
    ("yyyy-ddd", "2017-100"),
    ("ddd", "100"),
    ("iyyy-iw-id", "2017-10-3"),
    ("iyyy-mm", "2017-10"),
    ("J", "2457823"),
    ("J", "999999999999"),
    ("Q", "3"),
    ("cc", "20"),
    ("yyyy BC", "0044 BC"),
    ("yyyy-mm-dd", "99999999-01-01"),
    ("yyyy-mm-dd HH24", "294277-01-01 00"),
    ("yyyy-mm-dd HH24 TZH", "294277-01-01 00 +00"),
    ("FXdd.mm.yyyy", "10.03.2017"),
    ("FMddth.mm.yyyy", "10th.3.2017"),
];

/// Those that are read, one of each kind and some around a day's end.
const COMPARED: [&str; 17] = [
    "\"2017-03-10\".datetime()",
    "\"2017-03-11\".date()",
    "\"5874897-12-31\".date()",
    "\"0001-01-01\".date()",
    "\"12:34:56\".datetime()",
    "\"12:34:56\".time()",
    "\"12:34:56+00\".datetime()",
    "\"17:34:56+05\".datetime()",
    "\"12:34:56-05\".datetime()",
    "\"2017-03-10 00:00:00\".datetime()",
    "\"2017-03-10 05:00:00\".datetime()",
    "\"294276-12-31 23:59:59\".datetime()",
    "\"2017-03-10 05:00:00+00\".datetime()",
    "\"2017-03-10 00:00:00-05\".datetime()",
    "\"2017-03-09 18:30:00+00\".datetime()",
    "\"2017-03-11\"",
    "null",
];

const SIGNS: [&str; 6] = ["==", "!=", "<", "<=", ">", ">="];

/// A string as JSON and paths write it.
fn json(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\t', "\\t")
    )
}

fn chosen(zone: &str) -> Vec<Expr> {
    let mut all = Vec::new();
    for text in TEXTS {
        // Digits of a second have nothing to do with zones.
        let one = zone == "America/New_York";
        for method in &METHODS[..if one { METHODS.len() } else { 6 }] {
            all.push(call(1180, &json(text), &format!("$.{method}"), false));
            if one {
                all.push(call(4007, &json(text), &format!("$.{method}"), false));
            }
        }
    }
    for (n, a) in COMPARED.iter().enumerate() {
        for (m, b) in COMPARED.iter().enumerate() {
            let sign = SIGNS[(n + m) % 6];
            let paths = [format!("{a} {sign} {b}"), format!("{a} < {b}")];
            for path in &paths {
                all.push(call(2030, "1", path, false));
                all.push(call(4009, "1", path, true));
            }
        }
    }
    if zone != "America/New_York" {
        return all;
    }
    for (template, text) in BY {
        for (method, silent) in [("", false), (".type()", false), ("", true)] {
            let path = format!("$.datetime({}){method}", json(template));
            all.push(call(4007, &json(text), &path, silent));
        }
    }
    // What stands behind them, before them and around.
    let docs = [
        r#"["2017-03-10", "12:34:56", "12:34:56+03", "2017-03-10 12:34:56", "2017-03-10T12:34:56+03"]"#,
        r#"["2017-03-10", 1, "12:34:56"]"#,
        r#"[{"at": "2017-03-10"}, {"at": "2017-03-11 01:00:00"}, {"at": "x"}, {"at": null}]"#,
        "1.5",
        "null",
        "[]",
        "{}",
        "true",
        "\"10.03.2017\"",
    ];
    let paths = [
        "$[*].datetime()",
        "strict $.datetime()",
        "$.datetime().type()",
        "$.datetime().string()",
        "$.datetime().size()",
        "$.datetime().datetime()",
        "$.datetime().string().datetime()",
        "$.datetime().abs()",
        "$.datetime().double()",
        "$.datetime().integer()",
        "$.datetime().number()",
        "$.datetime().boolean()",
        "$.datetime().keyvalue()",
        "$.datetime().a",
        "strict $.datetime().a",
        "$.datetime()[0]",
        "-$.datetime()",
        "$.datetime() + 1",
        "$.date()",
        "$.time()",
        "$.time_tz()",
        "$.timestamp().string()",
        "$.timestamp_tz()",
        "$.datetime() starts with \"2\"",
        "$.datetime() like_regex \"2\"",
        "$.datetime() == $.datetime()",
        "$[*].datetime() ? (@ > \"2016-01-01\".date())",
        "$[*].datetime() ? (@ > \"12:00:00\".time())",
        "$[*] ? (@.at.datetime() < \"2017-03-11\".date())",
        "$[*] ? (@.at.datetime() < \"2017-03-11 00:00:00+00\".datetime())",
        "$[*] ? ((@.at.datetime() < \"2017-03-11\".date()) is unknown)",
        "$.datetime(\"dd.mm.yyyy\") ? (@ == \"10.03.2017\".datetime(\"dd.mm.yyyy\"))",
        "$.datetime(\"dd.mm.yyyy\") ? (@ < \"03/11/2017\".datetime(\"mm/dd/yyyy\"))",
        "$.datetime(\"dd_mm\")",
        "($.datetime(\"dd_mm\") == 1) is unknown",
    ];
    for doc in docs {
        for path in paths {
            all.extend(ZONED.map(|f| call(f, doc, path, false)));
            all.extend(FUNCS.map(|f| call(f, doc, path, false)));
            all.push(call(4007, doc, path, true));
        }
    }
    all
}

#[test]
fn times_are_read_and_compared_as_recorded() {
    let sessions = ZONES.map(|zone| session(zone, chosen(zone)));
    recorded::check_in("jsonpath_times", &sessions);
}

/// A string that is nearly a time.
fn text(rng: &mut Rng) -> String {
    let two = |rng: &mut Rng, most| match rng.below(12) {
        0 => rng.below(100).to_string(),
        1 => format!(" {}", rng.below(most)),
        2 => rng.pick(&["", "-1", "007", "x"]).into(),
        _ => format!("{:02}", rng.below(most)),
    };
    let mut s = String::new();
    let shape = rng.below(3);
    if shape != 1 {
        s += &match rng.below(8) {
            0 => rng.below(300_000).to_string(),
            1 => rng.below(100).to_string(),
            _ => (1970 + rng.below(80)).to_string(),
        };
        s += &format!("-{}-{}", two(rng, 13), two(rng, 32));
    }
    if shape == 2 {
        s += rng.pick(&[" ", " ", "T", "T", "T", "  ", "t", ""]);
    }
    if shape != 0 {
        s += &format!("{}:{}:{}", two(rng, 25), two(rng, 61), two(rng, 61));
        if rng.below(2) == 0 {
            let digits = rng.below(7) as usize;
            s += &format!(".{:06}", rng.below(1_000_000))[..=digits];
        }
        s += rng.pick(&[
            "", "", "", "Z", "+03", "-11:30", " +5", " EST", "+16", "+3:5", "CET", " America", "-",
        ]);
    }
    s + rng.pick(&["", "", "", "", "", " ", "\\n", "0", "a"])
}

fn random(rng: &mut Rng, n: usize) -> Vec<Expr> {
    const FIELDS: [&str; 44] = [
        "yyyy", "yyyy", "yyyy", "yyy", "yy", "y", "mm", "mm", "mm", "dd", "dd", "dd", "HH24",
        "HH24", "HH24", "HH12", "HH", "MI", "MI", "MI", "SS", "SS", "SS", "MS", "US", "FF1", "FF3",
        "FF5", "TZH", "TZM", "TZ", "OF", "AM", "BC", "Mon", "Day", "ddd", "J", "SSSSS", "iyyy",
        "iw", "id", "ww", "Q",
    ];
    const BETWEEN: [&str; 14] = [
        "-", "-", ":", ":", ".", " ", " ", "", "/", ",", ";", "'", "_", "\"T\"",
    ];
    let mut all = Vec::new();
    for _ in 0..n {
        let f = rng.pick(&[4007, 1180, 1180, 1180]);
        let silent = rng.below(8) == 0;
        let (a, b) = (text(rng), text(rng));
        let method = rng.pick(&METHODS);
        let (doc, path) = match rng.below(4) {
            0 => (a, format!("$.{method}")),
            1 => {
                let sign = rng.pick(&SIGNS);
                let other = rng.pick(&METHODS[..6]);
                (a, format!("$.{method} {sign} \"{b}\".{other}"))
            }
            _ => {
                // A time in the form of a template, in most of its parts.
                let (mut template, mut text) = (String::new(), String::new());
                for _ in 0..1 + rng.below(6) {
                    let field = rng.pick(&FIELDS);
                    let between = rng.pick(&BETWEEN);
                    template += &format!("{field}{between}");
                    text += &match field {
                        "yyyy" | "iyyy" => (1900 + rng.below(200)).to_string(),
                        "TZH" | "OF" => format!("{}{}", rng.pick(&["+", "-", ""]), rng.below(17)),
                        "TZ" => rng.pick(&["EST", "+3", "-04:30", "utc", "zz"]).into(),
                        "AM" => rng.pick(&["am", "PM", "p"]).into(),
                        "BC" => rng.pick(&["BC", "ad"]).into(),
                        "Mon" => rng.pick(&["Jan", "feb", "x"]).into(),
                        "Day" => rng.pick(&["Monday", "sunday", "x"]).into(),
                        "J" | "SSSSS" => rng.below(90_000).to_string(),
                        "MS" | "US" | "FF1" | "FF3" | "FF5" => rng.below(1_000).to_string(),
                        _ => format!("{:02}", rng.below(24)),
                    };
                    text += &match rng.below(20) {
                        0 => rng.pick(&BETWEEN).replace('"', ""),
                        _ => between.replace('"', ""),
                    };
                }
                let path = format!("$.datetime({})", json(&template));
                (text, format!("{path}{}", rng.pick(&["", ".type()"])))
            }
        };
        all.push(call(f, &format!("\"{doc}\""), &path, silent));
    }
    all
}

/// `PSCALE_FUZZ_SEEDS` rounds of 4,000 random ones, against a server.
#[test]
#[ignore = "asks a live Postgres (PSCALE_PG17)"]
fn random_times_are_read_as_postgres_reads_them() {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let rounds = std::env::var("PSCALE_FUZZ_SEEDS").map_or(4, |v| v.parse().expect("a number"));
    let mut found = 0;
    for seed in 0..rounds {
        let mut rng = Rng::new(0x4007_0000 + seed);
        let s = session(ZONES[seed as usize % ZONES.len()], random(&mut rng, 4_000));
        let (queries, ours) = recorded::ours(&s);
        let theirs = answers(&conn, &s.set, &queries);
        let each = queries.iter().zip(ours.iter().zip(&theirs));
        let differ: Vec<_> = each.filter(|(_, (o, t))| o != t).take(20).collect();
        assert!(differ.is_empty(), "seed {seed}: {differ:#?}");
        found += ours.iter().filter(|o| !o.starts_with("ERROR")).count();
    }
    assert!(found > 1_000, "{found} answers that are no error");
}
