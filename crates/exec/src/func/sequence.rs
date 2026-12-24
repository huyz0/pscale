//! `nextval` and its like (`sequence.c`): the session's host has the numbers.

use super::draws::session;
use super::kernel::{Arg, Bool, Int8, Reader, fixed};
use super::objects::Regclass;
use super::{Entry, Run, Val};
use crate::error::Result;
use crate::scalar::eval::Env;
use crate::scalar::session::Host;
use crate::types::{Datum, TypeKind};

const fn entry(oid: u32, name: &'static str, args: &'static [TypeKind], run: Run) -> Entry {
    returns(oid, name, args, TypeKind::Int8, run)
}

const fn returns(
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

fn host<'a>(env: &Env<'a>) -> Result<&'a dyn Host> {
    session(env)?.host()
}

fn next(id: i64, n: usize, env: &Env<'_>) -> Result<Vec<i64>> {
    host(env)?.next_numbers(id as u32, n)
}

fn set(id: i64, value: i64, called: bool, env: &Env<'_>) -> Result<i64> {
    host(env)?.set_number(id as u32, value, called)?;
    Ok(value)
}

/// What `f` makes of how far the sequence is; null for null.
fn of(id: &Datum, env: &Env<'_>, f: fn((i64, i64, bool)) -> Datum) -> Result<Datum> {
    match id {
        Datum::Null => Ok(Datum::Null),
        id => host(env)?.number(Regclass::of(id) as u32).map(f),
    }
}

pub(super) static TABLE: &[Entry] = &[
    entry(
        1574,
        "nextval",
        &[TypeKind::Regclass],
        Run::Each(
            |args, n, sel, env| {
                if let Val::Const(d, _) = &args[0] {
                    // All rows' at once.
                    let mut all = next(Regclass::of(d), sel.len(), env)?;
                    all.reverse();
                    let all = std::cell::RefCell::new(all);
                    let each = |_| Ok(all.borrow_mut().pop().unwrap_or_default());
                    return fixed::<Int8>(args, n, sel, each);
                }
                let of = Reader::<Regclass>::new(&args[0]);
                fixed::<Int8>(args, n, sel, |i| Ok(next(of.get(i), 1, env)?[0]))
            },
            |args, env| Ok(Datum::Int8(next(Regclass::of(&args[0]), 1, env)?[0])),
        ),
    ),
    entry(
        1575,
        "currval",
        &[TypeKind::Regclass],
        Run::Each(
            |args, n, sel, env| {
                let of = Reader::<Regclass>::new(&args[0]);
                let last = |i| host(env)?.last_number(Some(of.get(i) as u32));
                fixed::<Int8>(args, n, sel, last)
            },
            |args, env| {
                let id = Regclass::of(&args[0]) as u32;
                host(env)?.last_number(Some(id)).map(Datum::Int8)
            },
        ),
    ),
    entry(
        2559,
        "lastval",
        &[],
        Run::Each(
            |args, n, sel, env| fixed::<Int8>(args, n, sel, |_| host(env)?.last_number(None)),
            |_, env| host(env)?.last_number(None).map(Datum::Int8),
        ),
    ),
    entry(
        1576,
        "setval",
        &[TypeKind::Regclass, TypeKind::Int8],
        Run::Each(
            |args, n, sel, env| {
                let of = Reader::<Regclass>::new(&args[0]);
                let to = Reader::<Int8>::new(&args[1]);
                fixed::<Int8>(args, n, sel, |i| set(of.get(i), to.get(i), true, env))
            },
            |args, env| {
                let (id, value) = (Regclass::of(&args[0]), Int8::of(&args[1]));
                set(id, value, true, env).map(Datum::Int8)
            },
        ),
    ),
    entry(
        1765,
        "setval",
        &[TypeKind::Regclass, TypeKind::Int8, TypeKind::Bool],
        Run::Each(
            |args, n, sel, env| {
                let of = Reader::<Regclass>::new(&args[0]);
                let to = Reader::<Int8>::new(&args[1]);
                let called = Reader::<Bool>::new(&args[2]);
                fixed::<Int8>(args, n, sel, |i| {
                    set(of.get(i), to.get(i), called.get(i), env)
                })
            },
            |args, env| {
                let (id, value) = (Regclass::of(&args[0]), Int8::of(&args[1]));
                set(id, value, Bool::of(&args[2]), env).map(Datum::Int8)
            },
        ),
    ),
    entry(
        4032,
        "pg_sequence_last_value",
        &[TypeKind::Regclass],
        Run::EachNulls(|args, env| {
            of(&args[0], env, |(last, _, called)| match called {
                true => Datum::Int8(last),
                false => Datum::Null,
            })
        }),
    ),
    returns(
        1665,
        "pg_get_serial_sequence",
        &[TypeKind::Text, TypeKind::Text],
        TypeKind::Text,
        Run::Row(|args, env| {
            let [Datum::Text(table), Datum::Text(column)] = args else {
                return Ok(Datum::Null);
            };
            let name = host(env)?.serial_sequence(table, column)?;
            Ok(name.map_or(Datum::Null, |n| Datum::Text(n.into())))
        }),
    ),
    // pscale's own, which `SELECT * FROM sequence` reads.
    entry(
        9201,
        "pscale_last_value",
        &[TypeKind::Regclass],
        Run::EachNulls(|args, env| of(&args[0], env, |(last, _, _)| Datum::Int8(last))),
    ),
    entry(
        9202,
        "pscale_log_cnt",
        &[TypeKind::Regclass],
        Run::EachNulls(|args, env| of(&args[0], env, |(_, left, _)| Datum::Int8(left))),
    ),
    returns(
        9203,
        "pscale_is_called",
        &[TypeKind::Regclass],
        TypeKind::Bool,
        Run::EachNulls(|args, env| of(&args[0], env, |(_, _, called)| Datum::Bool(called))),
    ),
];
