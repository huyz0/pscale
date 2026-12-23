//! Functions that take dates and times apart and make them, against
//! recorded answers of Postgres 17 in several zones (AC-205, AC-208).

mod common;

#[path = "common/parts.rs"]
mod parts;

use common::recorded::{self, Session};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// The most calls of one function in one zone: all that two arguments
/// allow, once.
const CALLS: [usize; 2] = [900, 150];

fn typed(v: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(v.into())).cast(SqlType::of(kind))
}

/// Every combination of the values of each argument, or some of them.
fn calls(func: Func, zone: &str, rng: &mut Rng, out: &mut Vec<Expr>) {
    let kinds = func.args();
    let most = CALLS[usize::from(kinds.len() > 2 || zone != "UTC")];
    let pools: Vec<_> = (0..kinds.len()).map(|i| parts::values(func, i)).collect();
    let all: usize = pools.iter().map(|p| p.len()).product();
    for n in 0..all.min(most) {
        let mut at = match all <= most {
            true => n,
            false => rng.below(all as u64) as usize,
        };
        let mut args = Vec::new();
        for (pool, kind) in pools.iter().zip(kinds) {
            args.push(typed(pool[at % pool.len()], *kind));
            at /= pool.len();
        }
        out.push(Expr::Func { func, args });
    }
    if func.name() != "overlaps" {
        return;
    }
    // Which of its arguments are null decides what it says.
    for nulls in 1..16 {
        for n in 0..6 {
            let args = pools.iter().zip(kinds).enumerate();
            let args = args.map(|(i, (pool, kind))| match nulls >> i & 1 {
                1 => Expr::null(SqlType::of(*kind)),
                _ => typed(pool[(n * (i + 2) + i) % pool.len()], *kind),
            });
            out.push(Expr::Func {
                func,
                args: args.collect(),
            });
        }
    }
}

#[test]
fn parts_of_times_are_as_recorded() {
    let mut rng = Rng::new(7);
    let mut sessions = Vec::new();
    for zone in ["UTC", "America/New_York", "Asia/Kolkata"] {
        let mut cases = Vec::new();
        for func in Func::all().filter(|f| parts::NAMES.contains(&f.name())) {
            // The others tell the time: `the_clock_is_the_transaction_s`.
            let today = matches!(func.oid(), 1386 | 2059) || func.args().is_empty();
            // `format_oracle` has `to_timestamp` of a text.
            let elsewhere = today || func.oid() == 1778;
            if !elsewhere && (zone == "UTC" || func.is_stable()) {
                calls(func, zone, &mut rng, &mut cases);
            }
        }
        sessions.push(Session {
            set: format!("SET TimeZone = '{zone}'; "),
            style: Style {
                zone: Zone::named(zone.as_bytes()).expect("a zone"),
                ..Style::default()
            },
            cases,
        });
    }
    recorded::check_in("parts", &sessions);
}

fn run(name: &str, args: Vec<(&str, TypeKind)>, env: &Env<'_>) -> Result<String, String> {
    let kinds: Vec<TypeKind> = args.iter().map(|a| a.1).collect();
    let e = Expr::Func {
        func: Func::named(name, &kinds).expect("in the table"),
        args: args.into_iter().map(|(v, kind)| typed(v, kind)).collect(),
    };
    let v = eval_row(&e.cast(SqlType::TEXT), &[], env);
    let whole = |e: pscale_exec::error::ExecError| {
        let more = [e.detail.as_deref(), e.hint.as_deref()]
            .into_iter()
            .flatten();
        std::iter::once(&*e.message)
            .chain(more)
            .collect::<Vec<_>>()
            .join(" | ")
    };
    match v {
        Ok(Datum::Text(s)) => Ok(s.to_string()),
        Ok(d) => Ok(format!("{d:?}")),
        Err(e) => Err(whole(e)),
    }
}

#[test]
fn the_clock_is_the_transaction_s() {
    // 2024-03-11 02:00 UTC: still the 10th in New York, where clocks went
    // forward that morning.
    let now = (8_836 * 24 + 2) * 3_600_000_000;
    let style = Style {
        zone: Zone::named(b"America/New_York").expect("a zone"),
        ..Style::default()
    };
    let env = Env {
        style: &style,
        now: Some(now),
        ..Env::default()
    };
    for name in ["now", "transaction_timestamp"] {
        assert_eq!(
            run(name, vec![], &env).as_deref(),
            Ok("2024-03-10 22:00:00-04")
        );
    }
    let age = |v, kind| run("age", vec![(v, kind)], &env);
    let at = "2024-02-09 12:00";
    assert_eq!(
        age(at, TypeKind::Timestamp).as_deref(),
        Ok("1 mon 12:00:00")
    );
    assert_eq!(
        age("2024-02-09 12:00-05", TypeKind::TimestampTz).as_deref(),
        Ok("1 mon 12:00:00")
    );
    let none = Env { now: None, ..env };
    assert!(run("now", vec![], &none).is_err());
}

#[test]
fn refusals_say_more_as_postgres_does() {
    let env = Env::default();
    let week = vec![("week", TypeKind::Text), ("1 mon", TypeKind::Interval)];
    assert_eq!(
        run("date_trunc", week, &env).unwrap_err(),
        "unit \"week\" not supported for type interval | Months usually have fractional weeks."
    );
    let int = |v| (v, TypeKind::Int4);
    let mut at = vec![int("2024"), int("1"), int("1"), int("0"), int("0")];
    at.extend([("0", TypeKind::Float8), ("5", TypeKind::Text)]);
    assert_eq!(
        run("make_timestamptz", at, &env).unwrap_err(),
        "invalid input syntax for type numeric time zone: \"5\" | \
         Numeric time zones must have \"-\" or \"+\" as first character."
    );
}
