//! `to_regclass` and its like (`regproc.c`): an object by its name, null if there is none.

use super::kernel::{Arg, Int8, Reader, Ret, Text, partial};
use super::zoned::zoned;
use super::{Entry, Run};
use crate::batch::{Column, Values};
use crate::error::{Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::regs::read;
use crate::types::{Datum, TypeKind};

/// Declares the types of objects' numbers.
macro_rules! numbers {
    ($($kind:ident)*) => {$(
        struct $kind;

        impl Arg for $kind {
            const KIND: TypeKind = TypeKind::$kind;
            type Ref<'a> = i64;
            type Rows<'a> = &'a [i64];
            fn rows(c: &Column) -> &[i64] {
                Int8::rows(c)
            }
            #[inline]
            fn at<'a: 'a>(rows: &'a [i64], i: usize) -> i64 {
                rows[i]
            }
            fn of(d: &Datum) -> i64 {
                match d {
                    Datum::Word(_, v) => *v,
                    _ => unreachable!("{d:?} is of another type"),
                }
            }
        }

        impl Ret for $kind {
            type Item = i64;
            fn values(v: Vec<i64>) -> Values {
                Values::I64(v)
            }
            fn datum(v: i64) -> Datum {
                Datum::Word(TypeKind::$kind, v)
            }
        }
    )*};
}

numbers! { Regclass Regcollation Regnamespace Regoper Regoperator Regproc Regprocedure Regrole Regtype }

/// The object that `name` stands for as a `kind`; `None` where the type's input function lets its
/// caller say that there is none, and an error where it raises one all the same.
fn find(kind: TypeKind, name: &[u8], env: &Env<'_>) -> Result<Option<i64>> {
    match read(kind, &String::from_utf8_lossy(name), &env.style.names) {
        Ok(oid) => Ok(Some(oid.into())),
        Err(e) => match e.state {
            SqlState::FeatureNotSupported | SqlState::InvalidParameterValue => Err(e),
            SqlState::SyntaxError if !e.message.starts_with("invalid type name") => Err(e),
            _ => Ok(None),
        },
    }
}

zoned! { TABLE;
    3495 "to_regclass" (s: Text) -> Regclass Partial true |env| = find(TypeKind::Regclass, s, env);
    4195 "to_regcollation" (s: Text) -> Regcollation Partial true |env| =
        find(TypeKind::Regcollation, s, env);
    4086 "to_regnamespace" (s: Text) -> Regnamespace Partial true |env| =
        find(TypeKind::Regnamespace, s, env);
    3492 "to_regoper" (s: Text) -> Regoper Partial true |env| = find(TypeKind::Regoper, s, env);
    3476 "to_regoperator" (s: Text) -> Regoperator Partial true |env| =
        find(TypeKind::Regoperator, s, env);
    3494 "to_regproc" (s: Text) -> Regproc Partial true |env| = find(TypeKind::Regproc, s, env);
    3479 "to_regprocedure" (s: Text) -> Regprocedure Partial true |env| =
        find(TypeKind::Regprocedure, s, env);
    4093 "to_regrole" (s: Text) -> Regrole Partial true |env| = find(TypeKind::Regrole, s, env);
    3493 "to_regtype" (s: Text) -> Regtype Partial true |env| = find(TypeKind::Regtype, s, env);
}
