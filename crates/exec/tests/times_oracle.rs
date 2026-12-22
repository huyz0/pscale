//! `time`, `timetz`, `timestamptz` and `interval` against recorded answers
//! of Postgres 17: text input and output under each style and in several
//! zones, casts, comparisons and arithmetic (AC-201 to AC-203, AC-208).

mod common;

use common::recorded::{self, Session};
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::scalar::datetime::{DateOrder, DateOutput, DateStyle};
use pscale_exec::scalar::tz::Zone;
use pscale_exec::scalar::{IntervalStyle, Style};
use pscale_exec::types::{Datum, SqlType, TypeKind};

#[path = "common/times_fixed.rs"]
mod times_fixed;
use times_fixed::{INTERVALS, STAMPS, TIMES, ZONED_TIMES};

fn typed(s: &str, ty: SqlType) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(ty)
}

fn session(zone: &str, date: &str, interval: &str, cases: Vec<Expr>) -> Session {
    let (output, order) = date.split_once(", ").expect("a style and an order");
    let style = Style {
        date: DateStyle {
            output: match output {
                "ISO" => DateOutput::Iso,
                "SQL" => DateOutput::Sql,
                "German" => DateOutput::German,
                _ => DateOutput::Postgres,
            },
            order: match order {
                "MDY" => DateOrder::Mdy,
                "DMY" => DateOrder::Dmy,
                _ => DateOrder::Ymd,
            },
        },
        interval: match interval {
            "postgres" => IntervalStyle::Postgres,
            "postgres_verbose" => IntervalStyle::Verbose,
            "sql_standard" => IntervalStyle::SqlStandard,
            _ => IntervalStyle::Iso,
        },
        zone: Zone::named(zone.as_bytes()).expect("a zone"),
        ..Style::default()
    };
    let set = format!(
        "SET TimeZone = '{zone}'; SET DateStyle = '{date}'; SET IntervalStyle = '{interval}'; "
    );
    Session { set, style, cases }
}

const ZONES: [&str; 8] = [
    "UTC",
    "America/New_York",
    "Europe/London",
    "Asia/Kolkata",
    "Australia/Lord_Howe",
    "Pacific/Apia",
    "America/Sao_Paulo",
    "FOO5BAR",
];
const STYLES: [&str; 5] = [
    "ISO, MDY",
    "Postgres, DMY",
    "SQL, MDY",
    "German, DMY",
    "ISO, YMD",
];

#[test]
fn intervals_read_and_print_as_recorded() {
    let mut sessions = Vec::new();
    for style in ["postgres", "postgres_verbose", "sql_standard", "iso_8601"] {
        let cases = INTERVALS.iter().map(|s| typed(s, SqlType::INTERVAL));
        sessions.push(session("UTC", "ISO, MDY", style, cases.collect()));
    }
    // What each typmod keeps, and how it reads a bare number.
    let mut cases = Vec::new();
    let full = 0xFFFF;
    for fields in [
        1 << 2,
        1 << 1,
        6,
        8,
        1 << 10,
        1 << 11,
        1 << 12,
        0x408,
        0xC08,
        0x1C08,
        0xC00,
        0x1C00,
        0x1800,
    ] {
        for s in [
            "1",
            "1 2",
            "1 2:03",
            "1 2:03:04.5678",
            "-3 years 5 mons 7 days 8:09:10.987654",
            "1:2",
            "P1Y2M3DT4H5M6S",
            "infinity",
            "x",
        ] {
            cases.push(typed(
                s,
                SqlType {
                    kind: TypeKind::Interval,
                    typmod: fields << 16 | full,
                },
            ));
        }
    }
    for p in 0..=6 {
        for s in ["1.23456789", "-0.5", "1 day 2:03:04.9999995"] {
            let ty = |fields: i32| SqlType {
                kind: TypeKind::Interval,
                typmod: fields << 16 | p,
            };
            cases.extend([typed(s, ty(0x7FFF)), typed(s, ty(0x1C08))]);
            cases.push(typed(s, SqlType::INTERVAL).cast(ty(1 << 12)));
        }
    }
    sessions.push(session("UTC", "ISO, MDY", "postgres", cases));
    recorded::check_in("intervals", &sessions);
}

#[test]
fn times_read_and_print_as_recorded() {
    let mut sessions = Vec::new();
    for style in STYLES {
        let mut cases: Vec<Expr> = Vec::new();
        cases.extend(TIMES.iter().map(|s| typed(s, SqlType::TIME)));
        cases.extend(ZONED_TIMES.iter().map(|s| typed(s, SqlType::TIMETZ)));
        cases.extend(STAMPS.iter().map(|s| typed(s, SqlType::TIMESTAMPTZ)));
        sessions.push(session("Asia/Kolkata", style, "postgres", cases));
    }
    for zone in ZONES {
        for style in ["ISO, MDY", "Postgres, MDY"] {
            let cases = STAMPS.iter().map(|s| typed(s, SqlType::TIMESTAMPTZ));
            sessions.push(session(zone, style, "postgres", cases.collect()));
        }
    }
    let mut cases = Vec::new();
    for p in 0..=6 {
        for kind in [
            TypeKind::Time,
            TypeKind::TimeTz,
            TypeKind::Timestamp,
            TypeKind::TimestampTz,
        ] {
            let to = SqlType { kind, typmod: p };
            for s in [
                "2001-02-03 23:59:59.9999995+02",
                "1999-01-08 04:05:06.123456-08",
            ] {
                cases.extend([typed(s, to), typed(s, SqlType::of(kind)).cast(to)]);
            }
        }
    }
    sessions.push(session("UTC", "ISO, MDY", "postgres", cases));
    recorded::check_in("times", &sessions);
}

/// Values for casts and operators.
fn values() -> Vec<(SqlType, &'static [&'static str])> {
    vec![
        (
            SqlType::DATE,
            &[
                "2000-01-01",
                "2011-12-30",
                "2024-03-10",
                "infinity",
                "-infinity",
                "4714-11-24 BC",
                "5874897-12-31",
            ],
        ),
        (
            SqlType::TIME,
            &["00:00", "24:00", "12:34:56.789012", "02:30"],
        ),
        (
            SqlType::TIMETZ,
            &[
                "00:00+00",
                "24:00-08",
                "16:00+00",
                "12:34:56.789012+05:30",
                "02:30-05",
            ],
        ),
        (
            SqlType::TIMESTAMP,
            &[
                "2000-01-01 00:00",
                "2024-03-10 02:30",
                "2024-11-03 01:30",
                "2011-12-30 12:00",
                "infinity",
                "-infinity",
                "4714-11-24 00:00 BC",
                "294276-12-31 23:59:59.999999",
            ],
        ),
        (
            SqlType::TIMESTAMPTZ,
            &[
                "2000-01-01 00:00+00",
                "2024-03-10 07:30+00",
                "2024-11-03 05:59:59.5+00",
                "2024-11-03 06:30+00",
                "infinity",
                "-infinity",
                "4714-11-24 00:00+00 BC",
                "294276-12-31 23:59:59.999999+00",
            ],
        ),
        (
            SqlType::INTERVAL,
            &[
                "0",
                "1 day",
                "24:00",
                "1 mon",
                "30 days",
                "-1 mon 45 days -12:34:56.789",
                "1 year",
                "infinity",
                "-infinity",
                "178956970 years 7 mons",
                "2147483647 days",
            ],
        ),
    ]
}

/// A comparison, a side widened as the planner widens it.
fn compared(op: BinaryOp, a: (&str, SqlType), b: (&str, SqlType)) -> Expr {
    let rank = |t: SqlType| match t.kind {
        TypeKind::Date => 0,
        TypeKind::Timestamp => 1,
        _ => 2,
    };
    let to = if rank(a.1) >= rank(b.1) { a.1 } else { b.1 };
    let side = |(s, t): (&str, SqlType)| match Func::comparable(t.kind, to.kind) {
        Some(func) => Expr::Func {
            func,
            args: vec![typed(s, t)],
        },
        None => typed(s, t),
    };
    side(a).binary(op, side(b))
}

#[test]
fn casts_and_operators_match_recorded_postgres() {
    let values = values();
    let mut cases = Vec::new();
    for (from, some) in &values {
        for s in *some {
            for (to, _) in &values {
                let e = typed(s, *from).cast(*to);
                if e.ty(&[]).is_ok() {
                    cases.push(e);
                }
            }
            for other in *some {
                for op in [BinaryOp::Eq, BinaryOp::Lt, BinaryOp::Ge] {
                    cases.push(compared(op, (s, *from), (other, *from)));
                }
            }
        }
    }
    let sums: Vec<Func> = Func::all()
        .filter(|f| {
            let sum = [
                "_pl_",
                "_mi_",
                "date_mi",
                "date_pl",
                "date_mii",
                "timestamp_mi",
                "timestamptz_mi",
            ];
            f.args().len() == 2 && sum.iter().any(|s| f.name().contains(s))
        })
        .collect();
    assert!(sums.len() > 20);
    for func in sums {
        let pool = |k: TypeKind| {
            let of = values.iter().find(|(t, _)| t.kind == k);
            of.map_or(&["0", "1", "-400", "2147483647"][..], |v| v.1)
        };
        for a in pool(func.args()[0]) {
            for b in pool(func.args()[1]) {
                let args = vec![
                    typed(a, SqlType::of(func.args()[0])),
                    typed(b, SqlType::of(func.args()[1])),
                ];
                cases.push(Expr::Func { func, args });
            }
        }
    }
    let sessions: Vec<Session> = ["UTC", "America/New_York", "Pacific/Apia"]
        .map(|zone| session(zone, "ISO, MDY", "postgres", cases.clone()))
        .into();
    recorded::check_in("times_ops", &sessions);
}

/// A date or timestamp against one of another type: Postgres compares each
/// pair of types by a function of its own, which this one widens.
#[test]
fn comparisons_across_types_match_recorded_postgres() {
    let values = values();
    let dated: Vec<_> = values
        .iter()
        .filter(|(t, _)| {
            matches!(
                t.kind,
                TypeKind::Date | TypeKind::Timestamp | TypeKind::TimestampTz
            )
        })
        .collect();
    let mut rows = Vec::new();
    for (a, some) in &dated {
        for (b, others) in &dated {
            for (x, y) in some.iter().flat_map(|x| others.iter().map(move |y| (x, y))) {
                rows.push(((*x, *a), (*y, *b)));
            }
        }
    }
    let zone = "America/New_York";
    let queries: Vec<String> = rows
        .iter()
        .map(|((x, a), (y, b))| {
            format!("SELECT ('{x}'::{a} < '{y}'::{b})::text || ('{x}'::{a} = '{y}'::{b})::text")
        })
        .collect();
    let style = session(zone, "ISO, MDY", "postgres", vec![]).style;
    let env = pscale_exec::scalar::eval::Env {
        style: &style,
        ..Default::default()
    };
    let ours: Vec<String> = rows
        .iter()
        .map(|(a, b)| {
            let v = |op| match pscale_exec::scalar::eval::eval_row(&compared(op, *a, *b), &[], &env)
            {
                Ok(Datum::Bool(v)) => v.to_string(),
                other => format!("{other:?}"),
            };
            v(BinaryOp::Lt) + &v(BinaryOp::Eq)
        })
        .collect();
    recorded::check_answers(
        "times_across",
        &format!("SET TimeZone = '{zone}'; "),
        &queries,
        &ours,
    );
}
