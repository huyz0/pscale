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
        #[doc = concat!("`", stringify!($kind), "` arguments and results, as numbers.")]
        pub(super) struct $kind;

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

numbers! { Regclass Regcollation Regconfig Regdictionary Regnamespace Regoper Regoperator Regproc Regprocedure Regrole Regtype }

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

/// Declares functions that only the session's catalog can answer: the number, name, arguments and
/// result of each. A null argument makes the result null.
macro_rules! asked {
    ($($oid:literal $name:literal ($($arg:ident),*) -> $ret:ident;)*) => {
        &[$($crate::func::objects::asked!(@one Row $oid $name ($($arg),*) -> $ret)),*]
    };
    (@one $run:ident $oid:literal $name:literal ($($arg:ident),*) -> $ret:ident) => {
        Entry {
            oid: $oid,
            name: $name,
            args: &[$($crate::types::TypeKind::$arg),*],
            ret: $crate::types::TypeKind::$ret,
            stable: true,
            run: $crate::func::Run::$run(|args, env| env.style.names.call($oid, args, env.style)),
        }
    };
}
pub(super) use asked;

/// `format_type(null, null)` is null, `format_type(23, null)` is not.
pub(super) static FORMAT_TYPE: &[Entry] =
    &[asked!(@one Nulls 1081 "format_type" (Oid, Int4) -> Text)];

pub(super) static ASKED: &[Entry] = asked! {
    3815 "pg_collation_is_visible" (Oid) -> Bool;
    2093 "pg_conversion_is_visible" (Oid) -> Bool;
    2081 "pg_function_is_visible" (Oid) -> Bool;
    2083 "pg_opclass_is_visible" (Oid) -> Bool;
    2082 "pg_operator_is_visible" (Oid) -> Bool;
    3829 "pg_opfamily_is_visible" (Oid) -> Bool;
    3403 "pg_statistics_obj_is_visible" (Oid) -> Bool;
    2079 "pg_table_is_visible" (Oid) -> Bool;
    3758 "pg_ts_config_is_visible" (Oid) -> Bool;
    3757 "pg_ts_dict_is_visible" (Oid) -> Bool;
    3756 "pg_ts_parser_is_visible" (Oid) -> Bool;
    3768 "pg_ts_template_is_visible" (Oid) -> Bool;
    2080 "pg_type_is_visible" (Oid) -> Bool;
    1216 "col_description" (Oid, Int4) -> Text;
    1348 "obj_description" (Oid) -> Text;
    1215 "obj_description" (Oid, Name) -> Text;
    1993 "shobj_description" (Oid, Name) -> Text;
    1387 "pg_get_constraintdef" (Oid) -> Text;
    2508 "pg_get_constraintdef" (Oid, Bool) -> Text;
    1716 "pg_get_expr" (PgNodeTree, Oid) -> Text;
    2509 "pg_get_expr" (PgNodeTree, Oid, Bool) -> Text;
    1573 "pg_get_ruledef" (Oid) -> Text;
    2504 "pg_get_ruledef" (Oid, Bool) -> Text;
    2098 "pg_get_functiondef" (Oid) -> Text;
    2162 "pg_get_function_arguments" (Oid) -> Text;
    2232 "pg_get_function_identity_arguments" (Oid) -> Text;
    3808 "pg_get_function_arg_default" (Oid, Int4) -> Text;
    2165 "pg_get_function_result" (Oid) -> Text;
    1643 "pg_get_indexdef" (Oid) -> Text;
    2507 "pg_get_indexdef" (Oid, Int4, Bool) -> Text;
    3352 "pg_get_partkeydef" (Oid) -> Text;
    3408 "pg_get_partition_constraintdef" (Oid) -> Text;
    3424 "pg_partition_root" (Regclass) -> Regclass;
    3415 "pg_get_statisticsobjdef" (Oid) -> Text;
    6174 "pg_get_statisticsobjdef_columns" (Oid) -> Text;
    1662 "pg_get_triggerdef" (Oid) -> Text;
    2730 "pg_get_triggerdef" (Oid, Bool) -> Text;
    1642 "pg_get_userbyid" (Oid) -> Name;
    1641 "pg_get_viewdef" (Oid) -> Text;
    2506 "pg_get_viewdef" (Oid, Bool) -> Text;
    3159 "pg_get_viewdef" (Oid, Int4) -> Text;
    1640 "pg_get_viewdef" (Text) -> Text;
    2505 "pg_get_viewdef" (Text, Bool) -> Text;
    3843 "pg_column_is_updatable" (Regclass, Int2, Bool) -> Bool;
    3842 "pg_relation_is_updatable" (Regclass, Bool) -> Int4;
    6121 "pg_relation_is_publishable" (Regclass) -> Bool;
};

/// `name[]`.
const NAMES: TypeKind = match TypeKind::Name.array() {
    Some(kind) => kind,
    None => TypeKind::Name,
};

pub(super) static SCHEMAS: &[Entry] = &[Entry {
    ret: NAMES,
    ..asked!(@one Row 1403 "current_schemas" (Bool) -> Name)
}];
