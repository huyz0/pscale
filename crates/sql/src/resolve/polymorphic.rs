//! `enforce_generic_type_consistency`: the result type of a call to a polymorphic function.

use super::select_common_type;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{Oid, UNKNOWN, is_polymorphic};

/// The result type of a polymorphic call: the type its `anyelement` or `anycompatible`
/// family resolved to (`enforce_generic_type_consistency`, for non-array results).
pub fn resolve_polymorphic(result: Oid, inputs: &[Oid], declared: &[Oid]) -> SqlResult<Oid> {
    if !is_polymorphic(result) {
        return Ok(result);
    }
    let elem: Vec<Oid> = inputs
        .iter()
        .zip(declared)
        .filter(|(i, d)| **i != UNKNOWN && matches!(**d, 2283 | 2776 | 3500))
        .map(|(i, _)| *i)
        .collect();
    let compat: Vec<Oid> = inputs
        .iter()
        .zip(declared)
        .filter(|(_, d)| matches!(**d, 5077 | 5079))
        .map(|(i, _)| *i)
        .collect();
    match result {
        2283 | 2776 | 3500 => elem.first().copied().ok_or_else(|| {
            SqlError::new(
                SqlState::DATATYPE_MISMATCH,
                "could not determine polymorphic type because input has type unknown",
            )
        }),
        5077 | 5079 => select_common_type(&compat, "polymorphic"),
        _ => Err(SqlError::unsupported(
            "a polymorphic array, range or enum result",
        )),
    }
}
