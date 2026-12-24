//! What follows a column's constraint: `DEFERRABLE` and its like (`transformConstraintAttrs`).

use pg_query::protobuf::{ConstrType, Constraint};

use super::syntax;
use crate::error::SqlResult;

/// Whether one of a column's `constraints`, which `sql` holds, may be deferred.
pub(super) fn any_deferrable<'a>(
    sql: &str,
    constraints: impl Iterator<Item = &'a Constraint>,
) -> SqlResult<bool> {
    // Whether the constraint before can have any, and what it was given of each kind.
    let (mut can, mut deferrable, mut deferred) = (false, None, None);
    let mut any = false;
    for k in constraints {
        let fail = |message: String| Err(syntax(message, sql, k.location));
        let (clause, last, given, kind) = match ConstrType::try_from(k.contype) {
            Ok(ConstrType::ConstrAttrDeferrable) => (
                "DEFERRABLE",
                &mut deferrable,
                true,
                "DEFERRABLE/NOT DEFERRABLE",
            ),
            Ok(ConstrType::ConstrAttrNotDeferrable) => (
                "NOT DEFERRABLE",
                &mut deferrable,
                false,
                "DEFERRABLE/NOT DEFERRABLE",
            ),
            Ok(ConstrType::ConstrAttrDeferred) => (
                "INITIALLY DEFERRED",
                &mut deferred,
                true,
                "INITIALLY IMMEDIATE/DEFERRED",
            ),
            Ok(ConstrType::ConstrAttrImmediate) => (
                "INITIALLY IMMEDIATE",
                &mut deferred,
                false,
                "INITIALLY IMMEDIATE/DEFERRED",
            ),
            t => {
                can = matches!(
                    t,
                    Ok(ConstrType::ConstrPrimary
                        | ConstrType::ConstrUnique
                        | ConstrType::ConstrExclusion
                        | ConstrType::ConstrForeign)
                );
                (deferrable, deferred) = (None, None);
                continue;
            }
        };
        if !can {
            return fail(format!("misplaced {clause} clause"));
        }
        if last.replace(given).is_some() {
            return fail(format!("multiple {kind} clauses not allowed"));
        }
        if deferrable == Some(false) && deferred == Some(true) {
            let m = "constraint declared INITIALLY DEFERRED must be DEFERRABLE";
            return fail(m.into());
        }
        any |= given;
    }
    Ok(any)
}
