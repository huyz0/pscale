//! `to_char`, `to_date`, `to_timestamp` and `to_number` against recorded
//! answers of Postgres 17, on templates that people write, on templates
//! made of any keywords, and on texts with something wrong in them
//! (AC-205, AC-209).

mod common;

#[path = "common/formats.rs"]
mod formats;

use common::recorded::{self, Session};
use formats::{INTERVALS, NUMBERS, TIMES, number_template, time_template};
use pscale_exec::expr::{Expr, Func};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::tz::Zone;
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

fn typed(v: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(v.into())).cast(SqlType::of(kind))
}

fn text(v: &str) -> Expr {
    Expr::lit(Datum::Text(v.into()))
}

fn call(name: &str, kind: TypeKind, args: [Expr; 2]) -> Expr {
    Expr::Func {
        func: Func::named(name, &[kind, TypeKind::Text]).expect("in the table"),
        args: args.into(),
    }
}

/// How many cases of made up templates there are of each sort;
/// `PSCALE_FORMAT_CASES` and `PSCALE_RECORD` try more.
fn made_up(few: usize) -> usize {
    let more = std::env::var("PSCALE_FORMAT_CASES").ok();
    more.and_then(|n| n.parse().ok()).unwrap_or(few)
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

#[test]
fn numbers_are_shown_as_recorded() {
    let mut rng = Rng::new(3);
    let mut cases = Vec::new();
    let mut show = |kind, v: &str, t: &str| {
        cases.push(call("to_char", kind, [typed(v, kind), text(t)]));
    };
    for (kind, values) in NUMBERS {
        for (n, t) in formats::NUMBER_TEMPLATES.iter().enumerate() {
            // Every template by `numeric`, and by the others some values.
            for (i, v) in values.iter().enumerate() {
                if *kind == TypeKind::Numeric || (i + n) % 4 == 0 {
                    show(*kind, v, t);
                }
            }
        }
        for _ in 0..made_up(500) {
            let v = rng.pick(values);
            show(*kind, v, &number_template(&mut rng));
        }
    }
    // As many digits after `V` as a type or a power of ten allows, and more.
    for n in [9, 10, 18, 19, 23, 38, 39, 60, 308, 309, 400] {
        let t = format!("9999V{}", "9".repeat(n));
        for (kind, v) in [
            (TypeKind::Numeric, "0"),
            (TypeKind::Float4, "1.5"),
            (TypeKind::Float8, "1.5"),
            (TypeKind::Int4, "7"),
            (TypeKind::Int8, "0"),
        ] {
            cases.push(call("to_char", kind, [typed(v, kind), text(&t)]));
        }
    }
    recorded::check("format_numbers", &cases);
}

#[test]
fn times_are_shown_as_recorded() {
    let mut rng = Rng::new(4);
    let mut sessions = Vec::new();
    for zone in ["UTC", "America/New_York", "Asia/Kolkata", "<+0130>-01:30"] {
        let mut cases = Vec::new();
        let mut show = |kind, v: &str, t: &str| {
            cases.push(call("to_char", kind, [typed(v, kind), text(t)]));
        };
        let kinds = [
            (TypeKind::TimestampTz, TIMES),
            (TypeKind::Timestamp, TIMES),
            (TypeKind::Interval, INTERVALS),
        ];
        for (kind, values) in kinds {
            if kind != TypeKind::TimestampTz && zone != "UTC" {
                continue;
            }
            for t in formats::TIME_TEMPLATES {
                for v in values {
                    show(kind, v, t);
                }
            }
            for _ in 0..made_up(400) {
                let v = rng.pick(values);
                show(kind, v, &time_template(&mut rng));
            }
        }
        sessions.push(session(zone, cases));
    }
    recorded::check_in("format_times", &sessions);
}

#[test]
fn numbers_are_read_as_recorded() {
    let mut rng = Rng::new(5);
    let mut cases = Vec::new();
    let mut read = |v: Expr, t: &str| {
        cases.push(call("to_number", TypeKind::Text, [v, text(t)]));
    };
    for t in formats::NUMBER_TEMPLATES {
        for v in formats::NUMBER_TEXTS {
            read(text(v), t);
        }
    }
    for _ in 0..made_up(1000) {
        let t = number_template(&mut rng);
        read(text(rng.pick(formats::NUMBER_TEXTS)), &t);
        // What the same template shows.
        let v = typed(rng.pick(NUMBERS[0].1), TypeKind::Numeric);
        read(call("to_char", TypeKind::Numeric, [v, text(&t)]), &t);
    }
    for n in [1, 21, 22, 37, 984, 985, 1000, 1001, 3000] {
        let t = format!("99V{}", "9".repeat(n));
        for v in ["12", "-3"] {
            cases.push(call("to_number", TypeKind::Text, [text(v), text(&t)]));
        }
    }
    recorded::check("format_to_number", &cases);
}

#[test]
fn times_are_read_as_recorded() {
    let mut rng = Rng::new(6);
    let mut sessions = Vec::new();
    for zone in ["UTC", "America/New_York"] {
        let mut cases = Vec::new();
        let mut read = |v: Expr, t: &str| {
            for name in ["to_timestamp", "to_date"] {
                if name == "to_timestamp" || zone == "UTC" {
                    cases.push(call(name, TypeKind::Text, [v.clone(), text(t)]));
                }
            }
        };
        for (v, t) in formats::TIME_TEXTS {
            read(text(v), t);
        }
        for _ in 0..made_up(600) {
            let t = time_template(&mut rng);
            let v = typed(rng.pick(TIMES), TypeKind::Timestamp);
            read(call("to_char", TypeKind::Timestamp, [v, text(&t)]), &t);
            let (v, t) = rng.pick(formats::TIME_TEXTS);
            // One of its characters is another, or missing.
            let mut v: Vec<char> = v.chars().collect();
            let at = rng.below(v.len() as u64 + 1) as usize;
            match v.get_mut(at) {
                Some(c) if rng.chance(2) => {
                    *c = rng.pick(&['0', '9', ' ', '-', '+', ':', 'a', 'M', 'é', '€', '.']);
                }
                Some(_) => _ = v.remove(at),
                None => v.push('7'),
            }
            read(text(&v.into_iter().collect::<String>()), t);
        }
        sessions.push(session(zone, cases));
    }
    recorded::check_in("format_to_time", &sessions);
}

#[test]
fn a_template_takes_memory_from_the_query() {
    let long = "9".repeat(200_000);
    let parts = |name, kind, v| call(name, kind, [typed(v, kind), text(&long)]);
    let calls = [
        parts("to_char", TypeKind::Numeric, "1"),
        parts("to_char", TypeKind::Timestamp, "2024-01-01"),
        parts("to_date", TypeKind::Text, "2024-01-01"),
        parts("to_number", TypeKind::Text, "1"),
    ];
    for e in &calls {
        let run = |bytes| {
            let budget = MemoryBudget::new(bytes);
            let env = Env {
                budget: Some(&budget),
                ..Env::default()
            };
            eval_row(e, &[], &env)
        };
        let refused = run(512 << 10).expect_err("too little memory");
        assert_eq!(refused.state.code(), "53200", "{e:?}");
        let err = run(64 << 20).err();
        assert!(err.is_none_or(|e| e.state.code() != "53200"));
    }
}
