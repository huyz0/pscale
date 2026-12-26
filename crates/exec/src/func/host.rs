//! Functions that ask the server which runs the session: its settings, its
//! version, how far an index is, a pause; and UUIDs of version 7, which it stamps with the time.

use std::time::Duration;

use super::draws::session;
use super::kernel::{
    Arg, Bool, Float8, Interval, Out, Reader, Text, TimestampTz, bytes, fixed, one_or_null,
    some_bytes,
};
use super::parts::Uuid;
use super::{Entry, Run};
use crate::arrays::each_part;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::name::cut;
use crate::scalar::session::{FROM_1970, Identity};
use crate::scalar::timestamptz;
use crate::types::{Datum, TypeKind};

const fn entry(
    oid: u32,
    name: &'static str,
    args: &'static [TypeKind],
    ret: TypeKind,
    run: Run,
) -> Entry {
    Entry {
        oid,
        name,
        args,
        ret,
        stable: true,
        run,
    }
}

/// A function that waits for so many seconds.
macro_rules! pause {
    ($oid:literal $name:literal $kind:ident |$v:ident, $env:ident| $seconds:expr) => {
        entry(
            $oid,
            $name,
            &[<$kind as Arg>::KIND],
            TypeKind::Void,
            Run::Each(
                |args, n, sel, $env| {
                    let each = Reader::<$kind>::new(&args[0]);
                    bytes(TypeKind::Void, args, n, sel, None, |i, _| {
                        let $v = each.get(i);
                        sleep($seconds, $env)
                    })
                },
                |args, $env| {
                    let $v = <$kind as Arg>::of(&args[0]);
                    sleep($seconds, $env)?;
                    Ok(Datum::Text("".into()))
                },
            ),
        )
    };
}

/// A function of no argument that gives the name of what the session has.
macro_rules! identity {
    ($oid:literal $name:literal $of:ident) => {
        entry(
            $oid,
            $name,
            &[],
            TypeKind::Name,
            Run::Row(|_, env| {
                let name = session(env)?.host()?.identity(Identity::$of)?;
                Ok(name.map_or(Datum::Null, |n| Datum::Text(n[..cut(n.as_bytes())].into())))
            }),
        )
    };
}

pub(super) static TABLE: &[Entry] = &[
    identity!(745 "current_user" CurrentUser),
    identity!(746 "session_user" SessionUser),
    identity!(861 "current_database" Database),
    identity!(1402 "current_schema" Schema),
    entry(
        1039,
        "getdatabaseencoding",
        &[],
        TypeKind::Name,
        Run::Row(|_, _| Ok(Datum::Text("UTF8".into()))),
    ),
    pause!(2626 "pg_sleep" Float8 |s, env| s),
    pause!(3935 "pg_sleep_for" Interval |v, env| {
        let now = session(env)?.now();
        until(timestamptz::add(now, v, Some(&env.style.zone))?, now)
    }),
    pause!(3936 "pg_sleep_until" TimestampTz |t, env| until(t, session(env)?.now())),
    entry(
        89,
        "version",
        &[],
        TypeKind::Text,
        Run::Row(|_, env| {
            let of = session(env)?.host()?.setting("server_version")?;
            let of = of.unwrap_or_default();
            let v = format!(
                "PostgreSQL {of} (pscale {}) on {}-{}, {}-bit",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::ARCH,
                std::env::consts::OS,
                usize::BITS
            );
            Ok(Datum::Text(v.into()))
        }),
    ),
    entry(
        2077,
        "current_setting",
        &[TypeKind::Text],
        TypeKind::Text,
        Run::Partial(
            |args, n, sel, env| {
                let name = Reader::<Text>::new(&args[0]);
                some_bytes(TypeKind::Text, args, n, sel, env.budget, |i, out| {
                    setting(name.get(i), false, env, out)
                })
            },
            |args, env| {
                one_or_null(TypeKind::Text, env.budget, |out| {
                    setting(Text::of(&args[0]), false, env, out)
                })
            },
        ),
    ),
    entry(
        3294,
        "current_setting",
        &[TypeKind::Text, TypeKind::Bool],
        TypeKind::Text,
        Run::Partial(
            |args, n, sel, env| {
                let name = Reader::<Text>::new(&args[0]);
                let missing_ok = Reader::<Bool>::new(&args[1]);
                some_bytes(TypeKind::Text, args, n, sel, env.budget, |i, out| {
                    setting(name.get(i), missing_ok.get(i), env, out)
                })
            },
            |args, env| {
                one_or_null(TypeKind::Text, env.budget, |out| {
                    setting(Text::of(&args[0]), Bool::of(&args[1]), env, out)
                })
            },
        ),
    ),
    entry(
        2078,
        "set_config",
        &[TypeKind::Text, TypeKind::Text, TypeKind::Bool],
        TypeKind::Text,
        Run::EachNulls(|args, env| {
            if args[0].is_null() {
                let e = "SET requires parameter name";
                return Err(ExecError::new(SqlState::NullValueNotAllowed, e));
            }
            let value = (!args[1].is_null()).then(|| text(&args[1]));
            let local = args[2] == Datum::Bool(true);
            let now = session(env)?.host()?.set(text(&args[0]), value, local)?;
            Ok(Datum::Text(now.into()))
        }),
    ),
    entry(
        3809,
        "pg_export_snapshot",
        &[],
        TypeKind::Text,
        Run::Each(
            |args, n, sel, env| {
                let host = session(env)?.host()?;
                bytes(TypeKind::Text, args, n, sel, env.budget, |_, out| {
                    out.put(host.export_snapshot()?.as_bytes())
                })
            },
            |_, env| {
                let id = session(env)?.host()?.export_snapshot()?;
                Ok(Datum::Text(id.into()))
            },
        ),
    ),
    // pscale's own, under one of its OIDs.
    entry(
        9200,
        "pscale_index_status",
        &[TypeKind::Text],
        TypeKind::Text,
        Run::Row(|args, env| {
            let mut parts = Vec::new(); // ALLOC: at most the text's length
            let bad = |_| ExecError::new(SqlState::Source("42602"), "invalid name syntax");
            each_part(text(&args[0]).as_bytes(), true, bad, |part| {
                let cut = &part[..cut(part)];
                parts.push(String::from_utf8_lossy(cut).into_owned());
                Ok(())
            })?;
            let status = session(env)?.host()?.index_status(&parts)?;
            Ok(Datum::Text(status.into()))
        }),
    ),
    entry(
        6429,
        "uuidv7",
        &[],
        TypeKind::Uuid,
        Run::Each(
            |args, n, sel, env| {
                let made = version_7(sel.len(), env)?;
                let next = std::cell::RefCell::new(made.into_iter());
                fixed::<Uuid>(args, n, sel, |_| {
                    Ok(next.borrow_mut().next().unwrap_or_default())
                })
            },
            |_, env| Ok(Datum::Uuid(version_7(1, env)?[0].to_be_bytes())),
        ),
    ),
    entry(
        6430,
        "uuidv7",
        &[TypeKind::Interval],
        TypeKind::Uuid,
        Run::Each(
            |args, n, sel, env| {
                let by = Reader::<Interval>::new(&args[0]);
                fixed::<Uuid>(args, n, sel, |i| shifted(by.get(i), env))
            },
            |args, env| {
                let id = shifted(Interval::of(&args[0]), env)?;
                Ok(Datum::Uuid(id.to_be_bytes()))
            },
        ),
    ),
    entry(
        6428,
        "uuidv4",
        &[],
        TypeKind::Uuid,
        super::draws::RANDOM_UUID,
    ),
];

fn text(d: &Datum) -> &str {
    match d {
        Datum::Text(s) => s,
        _ => "",
    }
}

/// Writes the setting's value; whether there is one.
fn setting(name: &[u8], missing_ok: bool, env: &Env<'_>, out: &mut Out<'_>) -> Result<bool> {
    let name = str::from_utf8(name).unwrap_or_default();
    let host = session(env)?.host()?;
    match host.setting(name)? {
        Some(v) => out.put(v.as_bytes()).map(|()| true),
        None if missing_ok => Ok(false),
        None => Err(host.no_setting(name)),
    }
}

/// The seconds from `now` to `t`.
fn until(t: i64, now: i64) -> f64 {
    match t {
        i64::MAX => f64::INFINITY,
        i64::MIN => f64::NEG_INFINITY,
        _ => t.saturating_sub(now) as f64 / 1e6,
    }
}

/// Waits for so many seconds: not at all for less than none or a NaN, and for ever for more
/// than a clock can tell.
fn sleep(seconds: f64, env: &Env<'_>) -> Result<()> {
    let host = session(env)?.host()?;
    let time = Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX);
    host.sleep(time)
}

/// `n` UUIDs of version 7, each greater than the last.
fn version_7(n: usize, env: &Env<'_>) -> Result<Vec<u128>> {
    let s = session(env)?;
    let mut random = vec![0; 8 * n];
    s.secret(&mut random)?;
    let made = s.stamps(n).zip(random.chunks_exact(8));
    Ok(made.map(|(ns, r)| stamped(ns, r)).collect())
}

/// `uuidv7(interval)`: of the time so much later.
fn shifted(by: crate::types::Interval, env: &Env<'_>) -> Result<u128> {
    let s = session(env)?;
    let mut random = [0; 8];
    s.secret(&mut random)?;
    let ns = s.stamps(1).next().unwrap_or_default();
    let out_of_range = |what: &str, detail| {
        let e = format!("{what} out of range for UUID version 7");
        ExecError::new(SqlState::DatetimeFieldOverflow, e).with_detail(detail)
    };
    let t = timestamptz::add(ns / 1000 - FROM_1970, by, Some(&env.style.zone))?;
    if t == i64::MAX || t == i64::MIN {
        let e = "UUID version 7 does not support infinite intervals.";
        return Err(out_of_range("interval", e));
    }
    // 48 bits of milliseconds since 1970.
    if !(-FROM_1970..(1 << 48) * 1000 - FROM_1970).contains(&t) {
        let e = "UUID version 7 supports timestamps from 1970-01-01 to approximately year 10889.";
        return Err(out_of_range("timestamp", e));
    }
    let us = t + FROM_1970;
    let id = stamp(us / 1000, us % 1000 * 1000 + ns % 1000);
    Ok(id | u128::from(u64::from_be_bytes(random) >> 2))
}

fn stamped(ns: i64, random: &[u8]) -> u128 {
    let random = random.iter().fold(0, |v, b| v << 8 | u64::from(*b));
    stamp(ns / 1_000_000, ns % 1_000_000) | u128::from(random >> 2)
}

/// RFC 9562, version 7: 48 bits of milliseconds since 1970, then 12 of the nanoseconds in the
/// last; without its 62 random bits.
fn stamp(ms: i64, ns: i64) -> u128 {
    let within = (ns << 12) / 1_000_000;
    (ms as u128) << 80 | 7 << 76 | (within as u128) << 64 | 2 << 62
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
