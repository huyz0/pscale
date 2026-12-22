//! Dates and times read by the transaction's clock, and the span of an
//! interval.

use crate::expr::Expr;
use crate::func::Func;
use crate::scalar::datetime::civil_from_days;
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::ops::to_text;
use crate::scalar::tz::Zone;
use crate::scalar::{Style, interval_in};
use crate::types::{Datum, Interval, SqlType, TimeTz};

/// 2024-07-01 22:30 UTC.
const SUMMER: i64 = ((8_948 * 24 + 22) * 60 + 30) * 60_000_000;
/// 2024-01-01 22:30 UTC.
const WINTER: i64 = SUMMER - 182 * 86_400_000_000;

fn read(text: &str, ty: SqlType, zone: &str, now: Option<i64>) -> String {
    let style = Style {
        zone: Zone::named(zone.as_bytes()).expect("a zone"),
        ..Style::default()
    };
    let env = Env {
        style: &style,
        now,
        ..Env::default()
    };
    let e = Expr::lit(Datum::Text(text.into())).cast(ty);
    match eval_row(&e, &[], &env) {
        Ok(v) => {
            let mut out = String::new();
            to_text(&v, &style, &mut out);
            out
        }
        Err(e) => e.state.code().into(),
    }
}

#[test]
fn words_for_the_present_are_read_by_the_clock_and_the_zone() {
    let at = |text, ty, zone| read(text, ty, zone, Some(SUMMER));
    let (york, tokyo) = ("America/New_York", "Asia/Tokyo");
    for (text, ty, zone, want) in [
        ("now", SqlType::DATE, york, "2024-07-01"),
        ("now", SqlType::DATE, tokyo, "2024-07-02"),
        ("yesterday", SqlType::DATE, tokyo, "2024-07-01"),
        ("today", SqlType::TIMESTAMP, tokyo, "2024-07-02 00:00:00"),
        ("now", SqlType::TIMESTAMP, tokyo, "2024-07-02 07:30:00"),
        ("now", SqlType::TIMESTAMPTZ, york, "2024-07-01 18:30:00-04"),
        (
            "tomorrow",
            SqlType::TIMESTAMPTZ,
            york,
            "2024-07-02 00:00:00-04",
        ),
        (
            "today 10:15",
            SqlType::TIMESTAMPTZ,
            tokyo,
            "2024-07-02 10:15:00+09",
        ),
        ("now", SqlType::TIME, york, "18:30:00"),
        ("now", SqlType::TIMETZ, york, "18:30:00-04"),
    ] {
        assert_eq!(at(text, ty, zone), want, "{text} as {ty:?} in {zone}");
    }
}

#[test]
fn a_time_without_a_date_takes_todays_offset() {
    let york = "America/New_York";
    let ty = SqlType::TIMETZ;
    assert_eq!(read("10:00", ty, york, Some(SUMMER)), "10:00:00-04");
    assert_eq!(read("10:00", ty, york, Some(WINTER)), "10:00:00-05");
    let zone = "10:00 America/New_York";
    assert_eq!(read(zone, ty, "UTC", Some(WINTER)), "22007");
    let dated = "2024-07-01 10:00 America/New_York";
    assert_eq!(read(dated, ty, "UTC", Some(WINTER)), "10:00:00-04");
}

/// `timetz_at_local`: by the season of the clock, except where the zone's
/// name is also an abbreviation, which stands for one offset.
#[test]
fn a_local_time_is_by_the_clock() {
    let at_local = Func::by_oid(6336).expect("timezone(timetz)");
    let t = Datum::TimeTz(TimeTz {
        micros: 10 * 3_600_000_000,
        zone: 0,
    });
    for (zone, now, west) in [
        ("America/New_York", SUMMER, 4),
        ("America/New_York", WINTER, 5),
        ("Europe/Paris", SUMMER, -2),
        ("CET", SUMMER, -1),
        ("CET", WINTER, -1),
        ("<+05>-5", SUMMER, -5),
    ] {
        let style = Style {
            zone: Zone::named(zone.as_bytes()).expect("a zone"),
            ..Style::default()
        };
        let env = Env {
            style: &style,
            now: Some(now),
            ..Env::default()
        };
        let want = TimeTz {
            micros: (10 - west) * 3_600_000_000,
            zone: west as i32 * 3_600,
        };
        let got = at_local.call(std::slice::from_ref(&t), &env).unwrap();
        assert_eq!(got, Datum::TimeTz(want), "{zone} at {now}");
    }
}

#[test]
fn an_interval_of_a_span_has_that_span() {
    let longest = Interval {
        months: i32::MAX,
        days: i32::MAX,
        micros: i64::MAX,
    };
    let shortest = Interval {
        months: i32::MIN,
        days: i32::MIN,
        micros: i64::MIN,
    };
    let day = 86_400_000_000;
    let spans = [0, 1, -1, day, -day, 30 * day, 45 * day + 7, -(31 * day) - 1];
    let ends = [longest.span(), shortest.span()];
    for span in spans.into_iter().chain(ends) {
        assert_eq!(Interval::of_span(span).span(), span);
    }
}

/// An interval written as Postgres writes it reads the same with a
/// leading space, which only the whole reader takes.
#[test]
fn both_readers_of_an_interval_agree() {
    let read = |s: &str, typmod| interval_in(s.as_bytes(), typmod, <&Style>::default());
    let parts = [
        "",
        "1 year",
        "-2 years",
        "+3 mons",
        "1 mon",
        "999999999 years",
        "178956970 years",
        "7 mons",
        "9 mons",
        "-4 days",
        "1 day",
        "1 days ago",
        "5",
        "01:02:03",
        "-10:59:59.5",
        "+999999999:00:00.000001",
        "9999999999:00:00",
        "1:60:00",
        "1:00:60",
        "1:00:00.",
        "1:00:00.1234567",
        "1:2:3",
        "1:02",
        "1:02:03.4x",
        "2 weeks",
    ];
    let mut read_fast = 0;
    for a in parts {
        for b in parts {
            for c in parts {
                let text = [a, b, c].join(" ");
                let text = text.trim();
                let whole = read(&format!(" {text}"), -1);
                let ours = read(text, -1);
                match (&ours, &whole) {
                    (Ok(x), Ok(y)) => {
                        assert_eq!(x, y, "{text}");
                        read_fast += 1;
                    }
                    (Err(x), Err(y)) => assert_eq!(x.state, y.state, "{text}"),
                    _ => panic!("{text}: {ours:?} and {whole:?}"),
                }
            }
        }
    }
    assert!(read_fast > 1000, "{read_fast}");
}

/// Every day of four centuries, and days far from them.
#[test]
fn days_and_dates_convert_both_ways() {
    let far = (-15..=15).map(|k| k * 146_097 * 900 + k);
    let ends = [i64::from(i32::MIN), i64::from(i32::MAX)];
    let mut last = None;
    for days in (-146_097..=146_097).chain(far).chain(ends) {
        let (y, m, d) = civil_from_days(days);
        // The sum of `days_from_civil`.
        let (year, month) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
        let (era, of_era) = (year.div_euclid(400), year.rem_euclid(400));
        let of_year = i64::from((153 * month + 2) / 5 + d - 1);
        let day = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year;
        assert_eq!(day - 730_425, days, "{y}-{m}-{d}");
        assert!(
            (1..=12).contains(&m) && (1..=31).contains(&d),
            "{y}-{m}-{d}"
        );
        if let Some((before, date)) = last
            && before + 1 == days
        {
            assert!(date < (y, m, d), "{y}-{m}-{d}");
        }
        last = Some((days, (y, m, d)));
    }
}
