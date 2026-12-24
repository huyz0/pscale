//! The operators and functions of the catalog as the executor has them.

use pscale_exec::expr::{BinaryOp, Func};

use crate::error::{SqlError, SqlResult};
use crate::pgcat::{OpRow, pg};
use crate::types::{self, Oid};

/// The executor's operator of this name between two operands.
pub(super) fn binary_op(name: &str) -> Option<BinaryOp> {
    Some(match name {
        "=" => BinaryOp::Eq,
        "<>" => BinaryOp::Ne,
        "<" => BinaryOp::Lt,
        "<=" => BinaryOp::Le,
        ">" => BinaryOp::Gt,
        ">=" => BinaryOp::Ge,
        "+" => BinaryOp::Add,
        "-" => BinaryOp::Sub,
        "*" => BinaryOp::Mul,
        "/" => BinaryOp::Div,
        "%" => BinaryOp::Mod,
        "||" => BinaryOp::Concat,
        "~~" => BinaryOp::Like,
        "!~~" => BinaryOp::NotLike,
        "~~*" => BinaryOp::ILike,
        "!~~*" => BinaryOp::NotILike,
        _ => return None,
    })
}

/// The function of the executor's table that an operator is.
pub(crate) fn function_of(row: &OpRow) -> Option<Func> {
    // `pg_proc` names some functions twice: for the operator and for calls.
    Func::by_oid(match row.proc {
        207 => 1394,
        221 => 1395,
        1230 => 1396,
        1251 => 1397,
        1253 => 1398,
        1704 => 1705,
        1739 => 2169,
        230 => 1344,
        231 => 1345,
        232 => 1368,
        // Those of `name`, which are those of `text`.
        79 => 1254,
        1252 => 1256,
        1240 => 1238,
        1241 => 1239,
        oid => oid,
    })
}

/// The name of an operator that is `f`.
pub(crate) fn op_name(f: Func) -> Option<&'static str> {
    let is = |row: &&OpRow| function_of(row) == Some(f);
    pg().operators.iter().find(is).map(|row| row.name)
}

pub(super) fn op_row(oid: Oid) -> SqlResult<&'static OpRow> {
    let pg = pg();
    pg.op_by_oid
        .get(&oid)
        .map(|&i| &pg.operators[i])
        .ok_or_else(|| SqlError::internal(&format!("operator {oid} is not in the catalog")))
}

pub(super) fn unsupported_op(name: &str, args: &[Oid]) -> SqlError {
    let a: Vec<&str> = args.iter().map(|&t| types::type_name(t)).collect();
    SqlError::unsupported(&format!(
        "operator {name}({}) in the executor",
        a.join(", ")
    ))
}

pub(super) fn unsupported_func(name: &str, args: &[Oid]) -> SqlError {
    SqlError::unsupported(&format!(
        "function {} in the executor",
        crate::resolve::func_signature(name, args)
    ))
}
