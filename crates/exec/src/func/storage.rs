//! `pg_relation_size` and its like (`dbsize.c`): what tables, indexes and databases take of storage.

use std::cell::RefCell;

use super::draws::session;
use super::kernel::{Arg, Int8, Reader, Text, partial};
use super::objects::Regclass;
use super::{Entry, Run, Sel, Val};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::session::SizeOf;
use crate::types::{Datum, TypeKind};

fn ask(of: &[SizeOf], env: &Env<'_>) -> Result<Vec<Option<i64>>> {
    // Of nulls alone nobody is asked.
    if of.is_empty() {
        return Ok(Vec::new());
    }
    session(env)?.host()?.sizes(of)
}

/// The sizes of a batch, asked for all at once.
fn all(
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
    of: impl Fn(usize) -> SizeOf,
) -> Result<Val<'static>> {
    let asked = RefCell::new(Vec::new());
    partial::<Int8>(args, n, sel, |i| {
        asked.borrow_mut().push(of(i));
        Ok(None)
    })?;
    let found = ask(&asked.into_inner(), env)?;
    let found = RefCell::new(found.into_iter());
    partial::<Int8>(args, n, sel, |_| Ok(found.borrow_mut().next().flatten()))
}

fn one(of: SizeOf, env: &Env<'_>) -> Result<Datum> {
    let found = ask(&[of], env)?.pop().flatten();
    Ok(found.map_or(Datum::Null, Datum::Int8))
}

/// Declares functions of one argument: its type, and what of it is measured.
macro_rules! sizes {
    ($($oid:literal $name:literal ($arg:ident) = $of:expr;)*) => {
        &[$(entry($oid, $name, &[TypeKind::$arg], Run::Each(
            |args, n, sel, env| {
                let rows = Reader::<$arg>::new(&args[0]);
                all(args, n, sel, env, |i| $of(rows.get(i)))
            },
            |args, env| one($of($arg::of(&args[0])), env),
        ))),*]
    };
}

const fn entry(oid: u32, name: &'static str, args: &'static [TypeKind], run: Run) -> Entry {
    Entry {
        oid,
        name,
        args,
        ret: TypeKind::Int8,
        stable: true,
        run,
    }
}

pub(super) static TABLE: &[Entry] = sizes! {
    2997 "pg_table_size" (Regclass) = |id| SizeOf::Relation(id as u32);
    2325 "pg_relation_size" (Regclass) = |id| SizeOf::Relation(id as u32);
    2998 "pg_indexes_size" (Regclass) = |id| SizeOf::Indexes(id as u32);
    2286 "pg_total_relation_size" (Regclass) = |id| SizeOf::Total(id as u32);
};

/// `pg_relation_size` of one of the files that Postgres has for a table. Here it has but one.
pub(super) static OF_FORK: &[Entry] = &[entry(
    2332,
    "pg_relation_size",
    &[TypeKind::Regclass, TypeKind::Text],
    Run::Each(
        |args, n, sel, env| {
            let rows = Reader::<Regclass>::new(&args[0]);
            let forks = Reader::<Text>::new(&args[1]);
            partial::<Int8>(args, n, sel, |i| {
                of_fork(rows.get(i) as u32, forks.get(i), env)
            })
        },
        |args, env| {
            let id = Regclass::of(&args[0]) as u32;
            let size = of_fork(id, Text::of(&args[1]), env)?;
            Ok(size.map_or(Datum::Null, Datum::Int8))
        },
    ),
)];

fn of_fork(id: u32, fork: &[u8], env: &Env<'_>) -> Result<Option<i64>> {
    let size = ask(&[SizeOf::Relation(id)], env)?.pop().flatten();
    match (size, fork) {
        (None, _) => Ok(None),
        (_, b"main") => Ok(size),
        (_, b"fsm" | b"vm" | b"init") => Ok(Some(0)),
        _ => {
            let e = ExecError::new(SqlState::InvalidParameterValue, "invalid fork name");
            let hint = r#"Valid fork names are "main", "fsm", "vm", and "init"."#;
            Err(e.with_hint(hint))
        }
    }
}

/// `pg_database_size`.
pub(super) static OF_DATABASE: &[Entry] = &[
    entry(
        2324,
        "pg_database_size",
        &[TypeKind::Oid],
        Run::EachNulls(|args, env| match &args[0] {
            Datum::Oid(id) => one(SizeOf::Database(*id), env),
            _ => Ok(Datum::Null),
        }),
    ),
    entry(
        2168,
        "pg_database_size",
        &[TypeKind::Name],
        Run::EachNulls(|args, env| match &args[0] {
            Datum::Text(name) => one(SizeOf::Named(name.to_string()), env),
            _ => Ok(Datum::Null),
        }),
    ),
];
