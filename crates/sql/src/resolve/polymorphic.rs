//! `enforce_generic_type_consistency`: what the polymorphic types of a call stand for.

use super::select_common_type;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{Oid, UNKNOWN, array_type_or_error, element_type, is_polymorphic};

/// `anyarray`, an array of what `anyelement` stands for.
pub const ANYARRAY: Oid = 2277;
/// `anycompatiblearray`, the same of `anycompatible`.
const ANYCOMPATIBLEARRAY: Oid = 5078;

/// The type that `of`, a declared argument or the result, stands for in a call on `inputs`: its
/// family's type, or an array of it.
pub fn resolve_polymorphic(of: Oid, inputs: &[Oid], declared: &[Oid]) -> SqlResult<Oid> {
    if !is_polymorphic(of) {
        return Ok(of);
    }
    let pairs = || inputs.iter().copied().zip(declared.iter().copied());
    match of {
        2283 | 2776 | 3500 | ANYARRAY => {
            let element = pairs()
                .filter(|(i, _)| *i != UNKNOWN)
                .find_map(|(i, d)| match d {
                    2283 | 2776 | 3500 => Some(i),
                    ANYARRAY => element_type(i),
                    _ => None,
                });
            let element = element.ok_or_else(|| {
                SqlError::new(
                    SqlState::DATATYPE_MISMATCH,
                    "could not determine polymorphic type because input has type unknown",
                )
            })?;
            match of {
                ANYARRAY => array_type_or_error(element),
                _ => Ok(element),
            }
        }
        5077 | 5079 | ANYCOMPATIBLEARRAY => {
            let compatible: Vec<Oid> = pairs()
                .filter_map(|(i, d)| match d {
                    5077 | 5079 => Some(i),
                    ANYCOMPATIBLEARRAY => Some(element_type(i).unwrap_or(UNKNOWN)),
                    _ => None,
                })
                .collect();
            let common = select_common_type(&compatible, "polymorphic")?;
            match of {
                ANYCOMPATIBLEARRAY => array_type_or_error(common),
                _ => Ok(common),
            }
        }
        _ => Err(SqlError::unsupported("a polymorphic range or enum result")),
    }
}
