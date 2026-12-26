use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use pscale_crypto::SeededRandom;
use pscale_sim::Entropy;

use super::*;
use crate::batch::{Batch, Column, Sel};
use crate::eval::eval;
use crate::expr::Expr;
use crate::scalar::Style;
use crate::scalar::eval::eval_row;
use crate::scalar::session::{Host, Session};
use crate::scalar::tz::Zone;
use crate::testgen::call;
use crate::types::SqlType;

#[path = "sequence_tests.rs"]
mod sequences;

/// Remembers how long it was asked to sleep.
#[derive(Default)]
struct Fake {
    slept: Arc<Mutex<Vec<Duration>>>,
    /// The numbers its sequences gave, and the calls that asked for them.
    numbers: Mutex<i64>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn note(&self, call: String) {
        self.asked.lock().unwrap().push(call);
    }
}

impl Host for Fake {
    fn setting(&self, name: &str) -> Result<Option<String>> {
        Ok((name == "server_version").then(|| "17.12".into()))
    }

    fn identity(&self, of: Identity) -> Result<Option<String>> {
        Ok((of != Identity::Schema).then(|| format!("{of:?}")))
    }

    fn no_setting(&self, name: &str) -> ExecError {
        ExecError::new(SqlState::InternalError, name)
    }

    fn set(&self, name: &str, value: Option<&str>, local: bool) -> Result<String> {
        Ok(format!("{name}={value:?} {local}"))
    }

    fn index_status(&self, name: &[String]) -> Result<String> {
        Ok(name.join("/"))
    }

    fn export_snapshot(&self) -> Result<String> {
        self.note("export".into());
        Ok(format!("{}", self.asked.lock().unwrap().len()))
    }

    fn sleep(&self, time: Duration) -> Result<()> {
        self.slept.lock().unwrap().push(time);
        Ok(())
    }

    fn next_numbers(&self, id: u32, n: usize) -> Result<Vec<i64>> {
        self.note(format!("next {id} {n}"));
        let mut last = self.numbers.lock().unwrap();
        *last += n as i64;
        Ok((*last - n as i64 + 1..=*last).collect())
    }

    fn last_number(&self, id: Option<u32>) -> Result<i64> {
        self.note(format!("last {id:?}"));
        Ok(id.map_or(-1, i64::from))
    }

    fn set_number(&self, id: u32, value: i64, called: bool) -> Result<()> {
        self.note(format!("set {id} {value} {called}"));
        Ok(())
    }

    fn number(&self, id: u32) -> Result<(i64, i64, bool)> {
        Ok((i64::from(id) * 10, 3, id != 7))
    }

    fn serial_sequence(&self, table: &str, column: &str) -> Result<Option<String>> {
        Ok((column != "plain").then(|| format!("{table}.{column}")))
    }
}

/// 2024-02-29 00:00:00.123456 UTC.
const NOW: i64 = 762_480_000_123_456;

fn session_at(now: impl Fn() -> i64 + Send + Sync + 'static) -> Session {
    Session::new(Box::new(now), Box::new(SeededRandom::new(Entropy::new(7))))
}

fn env(s: &Session) -> Env<'_> {
    Env {
        session: Some(s),
        ..Env::default()
    }
}

fn uuids(s: &Session, n: usize) -> Vec<u128> {
    let e = call("uuidv7", &[], vec![]);
    let batch = Batch::new(vec![], n);
    let v = eval(&e, &batch, Sel::All(n), &env(s)).unwrap();
    let c = v.into_column(n, Sel::All(n), &env(s)).unwrap();
    let id = |i| match c.datum(i) {
        Datum::Uuid(b) => u128::from_be_bytes(b),
        d => panic!("{d:?}"),
    };
    (0..n).map(id).collect()
}

/// The parts of a UUID of version 7: milliseconds since 1970, and the 4,096ths after them.
fn parts(id: u128) -> (i64, u32) {
    assert_eq!((id >> 76 & 15, id >> 62 & 3), (7, 2), "{id:032x}");
    ((id >> 80) as i64, (id >> 64) as u32 & 0xFFF)
}

#[test]
fn a_uuid_of_version_7_begins_with_its_time() {
    let s = session_at(|| NOW);
    let ms = (NOW + FROM_1970) / 1000;
    let all = uuids(&s, 2);
    // 456 microseconds are 1867.8 4,096ths of a millisecond.
    assert_eq!(parts(all[0]), (ms, 1867));
    assert_eq!(parts(all[1]), (ms, 1868));
    assert_ne!(all[0] as u64, all[1] as u64);
}

#[test]
fn uuids_of_version_7_ascend_whatever_the_clock_does() {
    let at = AtomicI64::new(NOW);
    // It goes back a second at every look.
    let s = session_at(move || at.fetch_sub(1_000_000, Relaxed));
    let mut all = uuids(&s, 5000);
    all.extend(uuids(&s, 1));
    let row = eval_row(&call("uuidv7", &[], vec![]), &[], &env(&s)).unwrap();
    let Datum::Uuid(row) = row else { panic!() };
    all.push(u128::from_be_bytes(row));
    all.extend(uuids(&s, 3000));
    // The time alone ascends, without the random bits.
    assert!(all.windows(2).all(|w| w[0] >> 64 < w[1] >> 64));
    assert!(uuids(&s, 0).is_empty());
}

#[test]
fn a_uuid_of_version_7_may_be_of_another_time() {
    let s = session_at(|| NOW);
    let shift = |v: &str| {
        let v = Expr::lit(Datum::Text(v.into())).cast(SqlType::INTERVAL);
        let e = call("uuidv7", &[TypeKind::Interval], vec![v]);
        eval_row(&e, &[], &env(&s))
    };
    let ms = (NOW + FROM_1970) / 1000;
    let day = 86_400_000;
    for (by, want) in [
        ("0", ms),
        ("1 day", ms + day),
        ("-1 month -2 ms", ms - 31 * day - 2),
        ("-54 years -1 month -28 days", 123),
    ] {
        let Datum::Uuid(id) = shift(by).unwrap() else {
            panic!()
        };
        let (got, within) = parts(u128::from_be_bytes(id));
        assert_eq!(got, want, "{by}");
        assert!((1867..1875).contains(&within), "{by}: {within}");
    }
    for (by, message) in [
        ("infinity", "interval"),
        ("-infinity", "interval"),
        ("-55 years", "timestamp"),
        ("8866 years", "timestamp"),
    ] {
        let e = shift(by).unwrap_err();
        assert_eq!(e.state, SqlState::DatetimeFieldOverflow);
        let want = format!("{message} out of range for UUID version 7");
        assert_eq!(e.message, want, "{by}");
        assert!(e.detail.is_some());
    }
    let last = "8865 years";
    assert!(shift(last).is_ok());
}

#[test]
fn each_row_sleeps() {
    let slept = Arc::<Mutex<Vec<Duration>>>::default();
    let s = session_at(|| NOW).with_host(Box::new(Fake {
        slept: Arc::clone(&slept),
        ..Fake::default()
    }));
    let of = |name, kind: SqlType, v: &[Datum]| {
        let batch = Batch::new(vec![Column::from_datums(kind, v).unwrap()], v.len());
        let e = call(name, &[kind.kind], vec![Expr::Column(0)]);
        eval(&e, &batch, Sel::All(v.len()), &env(&s)).unwrap();
        std::mem::take(&mut *slept.lock().unwrap())
    };
    let ms = Duration::from_millis;
    let f = Datum::Float8;
    let v = [f(0.25), Datum::Null, f(-1.0), f(f64::NAN), f(f64::INFINITY)];
    let want = [ms(250), ms(0), ms(0), Duration::MAX];
    assert_eq!(of("pg_sleep", SqlType::FLOAT8, &v), want);
    let t = Datum::TimestampTz;
    let v = [t(NOW + 2000), t(NOW - 1), t(i64::MAX), t(i64::MIN)];
    let want = [ms(2), ms(0), Duration::MAX, ms(0)];
    assert_eq!(of("pg_sleep_until", SqlType::TIMESTAMPTZ, &v), want);
    let v = [Datum::Interval(crate::types::Interval {
        months: 0,
        days: 1,
        micros: 5,
    })];
    let want = [Duration::from_micros(86_400_000_005)];
    assert_eq!(of("pg_sleep_for", SqlType::INTERVAL, &v), want);
}

#[test]
fn a_batch_reads_settings() {
    let s = session_at(|| NOW).with_host(Box::new(Fake::default()));
    let t = |v: &str| Datum::Text(v.into());
    let names = [t("server_version"), Datum::Null, t("other")];
    let batch = Batch::new(vec![Column::from_datums(SqlType::TEXT, &names).unwrap()], 3);
    let read = |sel: Sel<'_>, more: Vec<Expr>| {
        let kinds = [TypeKind::Text, TypeKind::Bool];
        let args: Vec<Expr> = std::iter::once(Expr::Column(0)).chain(more).collect();
        let e = call("current_setting", &kinds[..args.len()], args);
        let v = eval(&e, &batch, sel, &env(&s))?.into_column(3, sel, &env(&s))?;
        Ok::<_, ExecError>([0, 1, 2].map(|i| v.datum(i)))
    };
    let yes = || vec![Expr::lit(Datum::Bool(true))];
    let want = [t("17.12"), Datum::Null, Datum::Null];
    assert_eq!(read(Sel::All(3), yes()), Ok(want.clone()));
    assert_eq!(read(Sel::Some(&[0, 1]), vec![]).unwrap()[..2], want[..2]);
    assert_eq!(read(Sel::All(3), vec![]).unwrap_err().message, "other");
}

#[test]
fn each_row_exports_a_snapshot() {
    let s = session_at(|| NOW).with_host(Box::new(Fake::default()));
    let e = call("pg_export_snapshot", &[], vec![]);
    let batch = Batch::new(vec![], 3);
    let sel = Sel::Some(&[0, 2]);
    let v = eval(&e, &batch, sel, &env(&s)).unwrap();
    let v = v.into_column(3, sel, &env(&s)).unwrap();
    let t = |v: &str| Datum::Text(v.into());
    assert_eq!([v.datum(0), v.datum(2)], [t("1"), t("2")]);
    assert_eq!(eval_row(&e, &[], &env(&s)), Ok(t("3")));
    let bare = session_at(|| NOW);
    let e = eval_row(&e, &[], &env(&bare)).unwrap_err();
    assert_eq!(e.state, SqlState::FeatureNotSupported);
}

#[test]
fn a_setting_is_set_to_what_is_asked() {
    let s = session_at(|| NOW).with_host(Box::new(Fake::default()));
    let t = |v: &str| Datum::Text(v.into());
    let set = |args: [Datum; 3]| {
        let kinds = [TypeKind::Text, TypeKind::Text, TypeKind::Bool];
        let e = call(
            "set_config",
            &kinds,
            vec![Expr::Column(0), Expr::Column(1), Expr::Column(2)],
        );
        eval_row(&e, &args, &env(&s))
    };
    let (yes, no) = (Datum::Bool(true), Datum::Bool(false));
    let now = set([t("a.b"), t("c"), yes.clone()]);
    assert_eq!(now, Ok(t("a.b=Some(\"c\") true")));
    assert_eq!(set([t("a"), Datum::Null, no]), Ok(t("a=None false")));
    assert_eq!(
        set([t("a"), t(""), Datum::Null]),
        Ok(t("a=Some(\"\") false"))
    );
    let e = set([Datum::Null, t("c"), yes]).unwrap_err();
    assert_eq!(e.state, SqlState::NullValueNotAllowed);
}

#[test]
fn a_server_is_asked_and_there_must_be_one() {
    let alone = session_at(|| NOW);
    let s = session_at(|| NOW).with_host(Box::new(Fake::default()));
    let version = call("version", &[], vec![]);
    let Datum::Text(v) = eval_row(&version, &[], &env(&s)).unwrap() else {
        panic!()
    };
    assert!(v.starts_with("PostgreSQL 17.12 (pscale "), "{v}");
    assert!(v.ends_with("64-bit"), "{v}");
    let e = eval_row(&version, &[], &env(&alone)).unwrap_err();
    assert_eq!(e.state, SqlState::FeatureNotSupported);
}

#[test]
fn a_session_names_who_it_is_and_what_it_is_connected_to() {
    let s = session_at(|| NOW).with_host(Box::<Fake>::default());
    let named = |f: &str| {
        let e = call(f, &[], vec![]);
        assert_eq!(e.ty(&[]).unwrap(), SqlType::of(TypeKind::Name), "{f}");
        eval_row(&e, &[], &env(&s)).unwrap()
    };
    let text = |s: &str| Datum::Text(s.into());
    assert_eq!(named("current_user"), text("CurrentUser"));
    assert_eq!(named("session_user"), text("SessionUser"));
    assert_eq!(named("current_database"), text("Database"));
    assert_eq!(named("current_schema"), Datum::Null);
    assert_eq!(named("getdatabaseencoding"), text("UTF8"));
}

#[test]
fn a_setting_is_set_to_what_is_given() {
    let s = session_at(|| NOW).with_host(Box::<Fake>::default());
    let kinds = [TypeKind::Text, TypeKind::Text, TypeKind::Bool];
    let text = |t: &str| Expr::lit(Datum::Text(t.into()));
    let set = |value: Expr, local: Expr| {
        let e = call("set_config", &kinds, vec![text("a"), value, local]);
        eval_row(&e, &[], &env(&s)).unwrap()
    };
    let bool = |b| Expr::lit(Datum::Bool(b));
    let said = |t: &str| Datum::Text(t.into());
    assert_eq!(set(text("b"), bool(true)), said("a=Some(\"b\") true"));
    assert_eq!(set(text("b"), bool(false)), said("a=Some(\"b\") false"));
    let null = Expr::null(SqlType::TEXT);
    assert_eq!(set(null, Expr::null(SqlType::BOOL)), said("a=None false"));
}

#[test]
fn the_ends_of_time_are_endlessly_far() {
    assert_eq!(until(i64::MAX, 5), f64::INFINITY);
    assert_eq!(until(i64::MIN, 5), f64::NEG_INFINITY);
    assert_eq!(until(2_500_000, 500_000), 2.0);
}

#[test]
fn all_random_bytes_are_in_a_uuid() {
    let id = stamped(0, &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(id as u64, 2 << 62 | 0x0102_0304_0506_0708 >> 2);
}

#[test]
fn the_clock_and_the_dice_answer_as_in_postgres() {
    let s = session_at(|| NOW);
    let ask = |name: &str, kinds: &[TypeKind], args: Vec<Expr>| {
        eval_row(&call(name, kinds, args), &[], &env(&s))
    };
    let float = |v| vec![Expr::lit(Datum::Float8(v))];
    let random = || ask("random", &[], vec![]).unwrap();
    assert_eq!(
        ask("setseed", &[TypeKind::Float8], float(-0.5)),
        Ok(Datum::Text("".into()))
    );
    assert_eq!(random(), Datum::Float8(0.600_558_219_829_580_5));
    assert_ne!(random(), Datum::Float8(0.600_558_219_829_580_5));
    for (seed, shown) in [(-1.5, "-1.5"), (f64::NAN, "NaN")] {
        let e = ask("setseed", &[TypeKind::Float8], float(seed)).unwrap_err();
        let message = format!("setseed parameter {shown} is out of allowed range [-1,1]");
        assert_eq!(e.message, message);
    }
    let now = ask("timeofday", &[], vec![]).unwrap();
    assert_eq!(
        now,
        Datum::Text("Thu Feb 29 00:00:00.123456 2024 GMT".into())
    );
    let (mut ones, mut zeros) = (0, u128::MAX);
    for _ in 0..200 {
        let Ok(Datum::Uuid(id)) = ask("gen_random_uuid", &[], vec![]) else {
            panic!("not a uuid");
        };
        let id = u128::from_be_bytes(id);
        (ones, zeros) = (ones | id, zeros & id);
    }
    // Every bit is drawn but those of the version, 4, and of the variant, 10.
    let fixed = 0xF << 76 | 0b11 << 62;
    assert_eq!(ones, !fixed | 4 << 76 | 0b10 << 62);
    assert_eq!(zeros, 4 << 76 | 0b10 << 62);
}

/// Every byte of the seed counts: sessions whose seeds differ in one draw other numbers.
#[test]
fn every_byte_of_a_seed_counts() {
    struct Given([u8; 16]);
    impl pscale_crypto::SecureRandom for Given {
        fn fill(&mut self, out: &mut [u8]) -> Result<(), pscale_crypto::CryptoError> {
            out.copy_from_slice(&self.0);
            Ok(())
        }
    }
    let first = |seed| {
        let s = Session::new(Box::new(|| NOW), Box::new(Given(seed)));
        s.draw(|p| Ok((p.next(), p.next()))).unwrap()
    };
    let seed: [u8; 16] = std::array::from_fn(|i| i as u8 + 1);
    let mut seen = vec![first(seed)];
    for i in 0..16 {
        let mut other = seed;
        other[i] ^= 0x40;
        let n = first(other);
        assert!(!seen.contains(&n), "byte {i}");
        seen.push(n);
    }
}

#[test]
fn the_time_of_day_is_that_of_the_sessions_zone() {
    let s = session_at(|| NOW);
    let style = Style {
        zone: Zone::named(b"America/New_York").unwrap(),
        ..Style::DEFAULT
    };
    let env = Env {
        style: &style,
        ..env(&s)
    };
    let now = eval_row(&call("timeofday", &[], vec![]), &[], &env).unwrap();
    let there = "Wed Feb 28 19:00:00.123456 2024 EST";
    assert_eq!(now, Datum::Text(there.into()));
}

/// An index is named as in a statement, with its schema or without.
#[test]
fn an_index_is_named_like_a_relation() {
    let s = session_at(|| NOW).with_host(Box::new(Fake::default()));
    let status = |name: Datum| {
        let name = Expr::Literal {
            value: name,
            ty: SqlType::of(TypeKind::Text),
        };
        let e = call("pscale_index_status", &[TypeKind::Text], vec![name]);
        eval_row(&e, &[], &env(&s))
    };
    let long = "x".repeat(70);
    for (name, want) in [
        ("i", "i"),
        (" Public . \"A \"\"b\"\"\" ", "public/A \"b\""),
        ("a.b.c", "a/b/c"),
        (&*long, &long[..63]),
    ] {
        assert_eq!(
            status(Datum::Text(name.into())).unwrap(),
            Datum::Text(want.into())
        );
    }
    assert_eq!(status(Datum::Null).unwrap(), Datum::Null);
    for name in ["", "a b", "a.", ".a", "\"a", "\"\"", "1"] {
        let e = status(Datum::Text(name.into())).unwrap_err();
        assert_eq!(
            (e.state.code(), &*e.message),
            ("42602", "invalid name syntax")
        );
    }
}
