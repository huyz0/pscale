//! Which partition of a table a row belongs to, by the values of its key.

use std::borrow::Cow;

use super::kernel::{Bool, Int8, fixed, partial};
use super::{Entry, Run};
use crate::batch::{Column, Sel};
use crate::divide::{Share, hash, with, with_bytes};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::scalar::eval::Env;
use crate::scalar::regs::Divided;
use crate::types::array::ArrayRef;
use crate::types::{Datum, SqlType, TypeKind};

/// What is asked of a table's partitions.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Of {
    /// `satisfies_hash_partition`: whether a row is in a share.
    Share,
    /// The number of the partition that a row is in.
    Number,
}

/// The number of the function that `tableoid` calls, which has no name in SQL.
pub const PARTITION_OF: u32 = 9210;

pub(super) static TABLE: &[Entry] = &[
    Entry {
        oid: 5028,
        name: "satisfies_hash_partition",
        args: &[TypeKind::Oid, TypeKind::Int4, TypeKind::Int4],
        ret: TypeKind::Bool,
        stable: true,
        run: Run::Share(Of::Share),
    },
    Entry {
        oid: PARTITION_OF,
        name: "partition_of",
        args: &[TypeKind::Oid],
        ret: TypeKind::Oid,
        stable: true,
        run: Run::Share(Of::Number),
    },
];

fn refused(message: impl Into<String>) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, message)
}

fn share(modulus: i32, remainder: i32) -> Result<Share> {
    let e = "for hash partition must be";
    if modulus <= 0 {
        let e = format!("modulus {e} an integer value greater than zero");
        return Err(refused(e));
    }
    if remainder < 0 {
        let e = format!("remainder {e} an integer value greater than or equal to zero");
        return Err(refused(e));
    }
    if remainder >= modulus {
        return Err(refused(format!("remainder {e} less than modulus")));
    }
    Ok(Share {
        modulus: modulus as u32,
        remainder: remainder as u32,
    })
}

fn all_given(d: &Divided, given: usize) -> Result<()> {
    if d.key.len() == given {
        return Ok(());
    }
    Err(refused(format!(
        "number of partitioning columns ({}) does not match number of partition keys provided ({given})",
        d.key.len()
    )))
}

/// `IsBinaryCoercible`, of the kinds that a table is divided by.
fn stands_for(given: TypeKind, key: TypeKind) -> bool {
    use TypeKind as K;
    let is_number = |k: K| k == K::Oid || k.is_reg();
    given == key
        || matches!(
            (given, key),
            (K::Text, K::Varchar) | (K::Varchar, K::Text) | (K::Cidr, K::Inet)
        )
        || (is_number(given) || given == K::Int4) && is_number(key)
}

/// Checks the types of the values `given`; `None` is one that is not known.
fn check(d: &Divided, given: &[Option<TypeKind>]) -> Result<()> {
    all_given(d, given.len())?;
    for (i, (given, key)) in given.iter().zip(&d.key).enumerate() {
        if let Some(given) = given.filter(|g| !stands_for(*g, *key)) {
            return Err(refused(format!(
                "column {} of the partition key has type {}, but supplied value is of type {}",
                i + 1,
                key.name(),
                given.name()
            )));
        }
    }
    Ok(())
}

/// What the first arguments say: the table and the share, or that there is none.
fn asked(of: Of, first: &[Datum], env: &Env<'_>) -> Result<Option<(Divided, Option<Share>)>> {
    let share = match (of, first) {
        (Of::Share, [Datum::Oid(_), Datum::Int4(m), Datum::Int4(r)]) => Some(share(*m, *r)?),
        (Of::Share, _) => return Ok(None),
        (Of::Number, _) => None,
    };
    match first.first() {
        Some(Datum::Oid(table)) => Ok(Some((env.style.names.divided(*table)?, share))),
        _ => Ok(None),
    }
}

/// `None` where the table has no partition for the hash.
fn answer((d, share): &(Divided, Option<Share>), hash: u64) -> Option<i64> {
    match share {
        Some(share) => Some(share.has(hash).into()),
        None => d.shares.find(hash).map(|at| d.parts[at].into()),
    }
}

/// What is said where nothing was asked.
fn nothing(of: Of) -> Datum {
    match of {
        Of::Share => Datum::Bool(false),
        Of::Number => Datum::Null,
    }
}

fn datum(of: Of, v: Option<i64>) -> Datum {
    match (of, v) {
        (Of::Share, v) => Datum::Bool(v == Some(1)),
        (Of::Number, Some(v)) => Datum::Oid(v as u32),
        (Of::Number, None) => Datum::Null,
    }
}

pub(super) fn row(of: Of, args: &[Datum], env: &Env<'_>) -> Result<Datum> {
    let (first, key) = args.split_at(if of == Of::Share { 3 } else { 1 });
    let Some(asked) = asked(of, first, env)? else {
        return Ok(nothing(of));
    };
    let kinds: Vec<_> = key.iter().map(Datum::kind).collect();
    check(&asked.0, &kinds)?;
    Ok(datum(of, answer(&asked, hash(key)?)))
}

fn kind(v: &Val<'_>) -> Option<TypeKind> {
    Some(match v {
        Val::Const(_, ty) => ty.kind,
        Val::Col(c) => c.ty.kind,
    })
}

fn at(v: &Val<'_>, i: usize) -> Datum {
    match v {
        Val::Const(d, _) => d.clone(),
        Val::Col(c) => c.datum(i),
    }
}

/// The hash of row `i`.
fn hash_at(key: &[Val<'_>], i: usize) -> Result<u64> {
    key.iter().try_fold(0, |row, v| match v {
        Val::Const(d, _) => with(row, d),
        Val::Col(c) if !c.is_valid(i) => Ok(row),
        Val::Col(c) => match c.ty.kind {
            TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar | TypeKind::Bytea => {
                Ok(with_bytes(row, c.key_bytes(i)))
            }
            _ => with(row, &c.datum(i)),
        },
    })
}

pub(super) fn batch(
    of: Of,
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    let (first, key) = args.split_at(if of == Of::Share { 3 } else { 1 });
    let kinds: Vec<_> = key.iter().map(kind).collect();
    let of_row = |i: usize| -> Result<_> {
        let first: Vec<Datum> = first.iter().map(|v| at(v, i)).collect();
        let asked = asked(of, &first, env)?;
        if let Some((d, _)) = &asked {
            check(d, &kinds)?;
        }
        Ok(asked)
    };
    let is_same = |all: &[Val<'_>]| all.iter().all(|v| matches!(v, Val::Const(..)));
    let same = match is_same(first) {
        true => Some(of_row(0)?),
        false => None,
    };
    let one = |i: usize| -> Result<Option<i64>> {
        let own;
        let asked = match &same {
            Some(asked) => asked,
            None => {
                own = of_row(i)?;
                &own
            }
        };
        match asked {
            Some(asked) => Ok(answer(asked, hash_at(key, i)?)),
            None => Ok((of == Of::Share).then_some(0)),
        }
    };
    if same.is_some() && is_same(key) {
        let ret = match of {
            Of::Share => TypeKind::Bool,
            Of::Number => TypeKind::Oid,
        };
        return Ok(Val::Const(datum(of, one(0)?), SqlType::of(ret)));
    }
    match of {
        Of::Share => fixed::<Bool>(&[], n, sel, |i| Ok(u8::from(one(i)? == Some(1)))),
        Of::Number => Ok(match partial::<Int8>(&[], n, sel, one)? {
            // Numbers of objects lie as those do.
            Val::Col(c) => {
                let ty = SqlType::of(TypeKind::Oid);
                Val::Col(Cow::Owned(Column {
                    ty,
                    ..c.into_owned()
                }))
            }
            same => same,
        }),
    }
}

/// `satisfies_hash_partition` with `VARIADIC`.
pub(crate) fn satisfies(
    table: Option<u32>,
    [modulus, remainder]: [Option<i32>; 2],
    key: Option<ArrayRef<'_>>,
    env: &Env<'_>,
) -> Result<bool> {
    let (Some(table), Some(modulus), Some(remainder)) = (table, modulus, remainder) else {
        return Ok(false);
    };
    let share = share(modulus, remainder)?;
    let d = env.style.names.divided(table)?;
    let Some(key) = key else {
        return Ok(false);
    };
    let given = key.element();
    if let Some(i) = d.key.iter().position(|k| *k != given) {
        return Err(refused(format!(
            "column {} of the partition key has type \"{}\", but supplied value is of type \"{}\"",
            i + 1,
            d.key[i].name(),
            given.name()
        )));
    }
    all_given(&d, key.len())?;
    let values: Vec<Datum> = key.datums().collect();
    Ok(share.has(hash(&values)?))
}
