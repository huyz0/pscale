//! Functions whose every call is another: random numbers and the time of
//! day. A batch draws for its rows in order, as Postgres does row by row.

use std::cell::RefCell;

use super::kernel::{
    Arg, Float8, Int4, Int8, Num, Out, Reader, Ret, TimestampTz, bytes, fixed, one,
};
use super::parts::Uuid;
use super::{Entry, Run};
use crate::batch::Values;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::prng::Prng;
use crate::scalar::session::Session;
use crate::scalar::text::format_float8;
use crate::scalar::{draw, timestamptz};
use crate::types::{Datum, TypeKind};

impl Ret for Uuid {
    type Item = u128;
    fn values(v: Vec<u128>) -> Values {
        Values::U128(v)
    }
    fn datum(v: u128) -> Datum {
        Datum::Uuid(v.to_be_bytes())
    }
}

fn session<'a>(env: &Env<'a>) -> Result<&'a Session> {
    env.session
        .ok_or_else(|| ExecError::unsupported("a volatile function outside a session"))
}

const fn entry(oid: u32, name: &'static str, ret: TypeKind, run: Run) -> Entry {
    Entry {
        oid,
        name,
        args: &[],
        ret,
        stable: true,
        run,
    }
}

/// The time, and what has no argument to draw by.
pub(super) static CLOCKS: &[Entry] = &[
    entry(
        2648,
        "statement_timestamp",
        TypeKind::TimestampTz,
        Run::Row(|_, env| Ok(Datum::TimestampTz(session(env)?.statement()))),
    ),
    entry(
        2649,
        "clock_timestamp",
        TypeKind::TimestampTz,
        Run::Each(
            |args, n, sel, env| {
                let s = session(env)?;
                fixed::<TimestampTz>(args, n, sel, |_| Ok(s.now()))
            },
            |_, env| Ok(Datum::TimestampTz(session(env)?.now())),
        ),
    ),
    entry(
        274,
        "timeofday",
        TypeKind::Text,
        Run::Each(
            |args, n, sel, env| {
                let s = session(env)?;
                bytes(TypeKind::Text, args, n, sel, env.budget, |_, out| {
                    time_of_day(s.now(), env, out)
                })
            },
            |_, env| {
                let now = session(env)?.now();
                one(TypeKind::Text, env.budget, |out| time_of_day(now, env, out))
            },
        ),
    ),
    entry(
        3432,
        "gen_random_uuid",
        TypeKind::Uuid,
        Run::Each(
            |args, n, sel, env| {
                // The random bytes of all rows at once, then a row's each.
                let mut random = vec![0; 16 * sel.len()];
                session(env)?.secret(&mut random)?;
                let rows = RefCell::new(random.chunks_exact(16));
                fixed::<Uuid>(args, n, sel, |_| {
                    let mut id = [0; 16];
                    if let Some(row) = rows.borrow_mut().next() {
                        id.copy_from_slice(row);
                    }
                    Ok(version_4(id))
                })
            },
            |_, env| {
                let mut id = [0; 16];
                session(env)?.secret(&mut id)?;
                Ok(Uuid::datum(version_4(id)))
            },
        ),
    ),
    Entry {
        oid: 1599,
        name: "setseed",
        args: &[TypeKind::Float8],
        ret: TypeKind::Void,
        stable: true,
        run: Run::Each(
            |args, n, sel, env| {
                let seed = Reader::<Float8>::new(&args[0]);
                let s = session(env)?;
                bytes(TypeKind::Void, args, n, sel, None, |i, _| {
                    set_seed(s, seed.get(i))
                })
            },
            |args, env| {
                set_seed(session(env)?, Float8::of(&args[0]))?;
                Ok(Datum::Text("".into()))
            },
        ),
    },
];

/// Entries that draw from the session's generator, `p` in the body.
macro_rules! drawn {
    ($($oid:literal $name:literal ($($a:ident: $k:ident),*) -> $r:ident |$p:ident| = $body:expr;)*) => {
        pub(super) static TABLE: &[Entry] = &[$(Entry {
            oid: $oid,
            name: $name,
            args: &[$(<$k as Arg>::KIND),*],
            ret: <$r as Arg>::KIND,
            stable: true,
            run: Run::Each(
                |args, n, sel, env| {
                    let mut each = args.iter();
                    $(let $a = Reader::<$k>::new(each.next().expect("an argument"));)*
                    let _ = &mut each;
                    session(env)?.draw(|p| {
                        let p = RefCell::new(p);
                        fixed::<$r>(args, n, sel, |_i| {
                            $(let $a = $a.get(_i);)*
                            let $p: &mut Prng = &mut p.borrow_mut();
                            $body
                        })
                    })
                },
                |args, env| {
                    let mut each = args.iter();
                    $(let $a = <$k as Arg>::of(each.next().expect("an argument"));)*
                    let _ = &mut each;
                    let v: Result<<$r as Ret>::Item> = session(env)?.draw(|$p| $body);
                    v.map(<$r as Ret>::datum)
                },
            ),
        },)*];
    };
}

drawn! {
    1598 "random" () -> Float8 |p| = Ok(p.unit());
    6212 "random_normal" (mean: Float8, deviation: Float8) -> Float8 |p| =
        Ok(deviation * p.normal() + mean);
    6339 "random" (least: Int4, most: Int4) -> Int4 |p| =
        draw::between(p, least.into(), most.into()).map(|v| v as i32);
    6340 "random" (least: Int8, most: Int8) -> Int8 |p| = draw::between(p, least, most);
    6341 "random" (least: Num, most: Num) -> Num |p| = draw::numeric(p, least, most);
}

/// Marks random bits as a random UUID (RFC 4122, version 4).
fn version_4(mut id: [u8; 16]) -> u128 {
    id[6] = id[6] & 0x0F | 0x40;
    id[8] = id[8] & 0x3F | 0x80;
    u128::from_be_bytes(id)
}

fn set_seed(s: &Session, seed: f64) -> Result<()> {
    if !(-1.0..=1.0).contains(&seed) {
        let mut shown = String::new();
        // `%g`: six digits.
        format_float8(seed, -9, &mut shown);
        return Err(ExecError::new(
            SqlState::InvalidParameterValue,
            format!("setseed parameter {shown} is out of allowed range [-1,1]"),
        ));
    }
    s.seed(seed);
    Ok(())
}

/// `Tue Dec 22 15:07:00.123456 2026 UTC`.
fn time_of_day(now: i64, env: &Env<'_>, out: &mut Out<'_>) -> Result<()> {
    let mut text = String::new();
    timestamptz::push_time_of_day(now, &env.style.zone, &mut text);
    out.put(text.as_bytes())
}
