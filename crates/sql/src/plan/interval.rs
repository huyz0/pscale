//! Interval literals of a type with fields or a precision.

use pscale_exec::expr::Expr as X;
use pscale_exec::func::Func;
use pscale_exec::types::{Datum, SqlType as XType, TypeKind};

use super::lower::ty;
use crate::error::SqlResult;
use crate::ir::{Expr, Form};
use crate::types::{self, SqlType};

/// The string of `e`, if `e` is an interval literal of a type with fields or a precision. One that
/// is first cast to `interval` and then to that is none: `'5'::interval::interval year` is no year.
pub(crate) fn interval_literal(e: &Expr) -> Option<&Expr> {
    match e {
        Expr::Cast { arg, ty: t, .. } if t.oid == types::INTERVAL && t.typmod >= 0 => {
            match &**arg {
                Expr::Cast {
                    arg,
                    ty,
                    form: Form::Plain,
                    ..
                } if (ty.oid, arg.ty().oid) == (types::INTERVAL, types::UNKNOWN) => Some(arg),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `text` read as an interval literal of type `t`, whose fields say what a number without a unit
/// counts.
pub(crate) fn read_interval(text: X, t: SqlType) -> SqlResult<X> {
    let typmod = X::Literal {
        value: Datum::Int4(t.typmod),
        ty: XType::of(TypeKind::Int4),
    };
    let read = X::Func {
        func: Func::interval_literal(),
        args: vec![text.cast(XType::TEXT), typmod],
    };
    Ok(read.cast(ty(t)?))
}
