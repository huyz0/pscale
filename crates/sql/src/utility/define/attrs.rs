//! What follows a column's constraint: `DEFERRABLE` and its like (`transformConstraintAttrs`).

use pg_query::protobuf::{ConstrType, Constraint};

use super::syntax;
use crate::error::SqlResult;

/// Whether each of a column's `constraints`, which `sql` holds, may be deferred, and whether it is at first.
pub(super) fn deferrals<'a>(
    sql: &str,
    constraints: impl Iterator<Item = &'a Constraint>,
) -> SqlResult<Vec<(bool, bool)>> {
    // Whether the constraint before can have any, and what it was given of each kind.
    let (mut can, mut deferrable, mut deferred) = (false, None, None);
    let (mut all, mut of) = (Vec::new(), 0);
    for k in constraints {
        all.push((false, false));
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
                of = all.len() - 1;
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
        let is_deferred = deferred == Some(true);
        all[of] = (deferrable.unwrap_or(is_deferred), is_deferred);
    }
    Ok(all)
}
