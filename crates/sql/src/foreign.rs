//! Foreign keys: what one is, and which types refer to which (`ATAddForeignKeyConstraint`).

use crate::error::{SqlError, SqlResult};
use crate::resolve::{Ctx, can_coerce};
use crate::types::{
    CIDR, DATE, FLOAT4, FLOAT8, INET, INT2, INT4, INT8, NAME, Oid, TEXT, TIME, TIMESTAMP,
    TIMESTAMPTZ, TIMETZ, VARCHAR, element_type,
};

/// What happens to the rows that refer to one that goes or gets another key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefAction {
    /// `NO ACTION`: an error, unless there is such a row again by the time that is looked at.
    NoAction,
    /// `RESTRICT`: an error.
    Restrict,
    /// `CASCADE`: they follow.
    Cascade,
    /// `SET NULL`.
    SetNull,
    /// `SET DEFAULT`.
    SetDefault,
}

impl RefAction {
    /// The letter by which the grammar and `pg_constraint` tell it.
    pub fn letter(self) -> &'static str {
        match self {
            RefAction::NoAction => "a",
            RefAction::Restrict => "r",
            RefAction::Cascade => "c",
            RefAction::SetNull => "n",
            RefAction::SetDefault => "d",
        }
    }

    /// The one with this letter.
    pub fn of_letter(letter: &str) -> Option<RefAction> {
        use RefAction::{Cascade, NoAction, Restrict, SetDefault, SetNull};
        let all = [NoAction, Restrict, Cascade, SetNull, SetDefault];
        all.into_iter().find(|a| a.letter() == letter)
    }

    /// How a definition names it, unless it is the usual one.
    pub fn name(self) -> Option<&'static str> {
        match self {
            RefAction::NoAction => None,
            RefAction::Restrict => Some("RESTRICT"),
            RefAction::Cascade => Some("CASCADE"),
            RefAction::SetNull => Some("SET NULL"),
            RefAction::SetDefault => Some("SET DEFAULT"),
        }
    }

    /// Whether it only refuses.
    pub fn only_tests(self) -> bool {
        matches!(self, RefAction::NoAction | RefAction::Restrict)
    }
}

/// A foreign key. Columns are given by their ordinals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    /// Its id (`pg_constraint.oid`).
    pub id: u32,
    /// Its name.
    pub name: String,
    /// The table whose rows refer.
    pub table: u32,
    /// The columns that do.
    pub columns: Vec<usize>,
    /// The table whose rows are referred to.
    pub of: u32,
    /// Its columns, one for each of `columns`.
    pub keys: Vec<usize>,
    /// The id of its primary key or unique index over them, in whatever order.
    pub index: u32,
    /// `MATCH FULL`: all of the columns are null, or none.
    pub full: bool,
    /// `ON UPDATE`.
    pub on_update: RefAction,
    /// `ON DELETE`.
    pub on_delete: RefAction,
    /// The columns that `ON DELETE SET` is about, if not all.
    pub set: Vec<usize>,
    /// `DEFERRABLE`.
    pub deferrable: bool,
    /// `INITIALLY DEFERRED`.
    pub deferred: bool,
    /// Whether the rows from before it are known to refer to rows.
    pub valid: bool,
}

/// The types that one family of operators compares with each other.
const FAMILIES: [&[Oid]; 4] = [
    &[INT2, INT4, INT8],
    &[FLOAT4, FLOAT8],
    &[TEXT, NAME],
    &[DATE, TIMESTAMP, TIMESTAMPTZ],
];

/// Which values are equal depends on the session's time zone.
fn zoned() -> SqlError {
    SqlError::unsupported("a foreign key between types with and without a time zone")
}

/// Whether a column of type `from` can refer to one of type `to`: they are compared by the operator of the
/// index of `to`, after an implicit cast if there has to be one.
pub fn can_refer(from: Oid, to: Oid) -> SqlResult<bool> {
    if from == to {
        return Ok(true);
    }
    if FAMILIES
        .iter()
        .any(|f| f.contains(&from) && f.contains(&to))
    {
        if from == TIMESTAMPTZ || to == TIMESTAMPTZ {
            return Err(zoned());
        }
        return Ok(true);
    }
    if element_type(from).is_some() && element_type(to).is_some() {
        // `anyarray` is one type for both.
        return Ok(false);
    }
    if (from, to) == (TIME, TIMETZ) {
        return Err(zoned());
    }
    Ok(can_coerce(&[from], &[compared_as(to)], Ctx::Implicit))
}

/// The type that the operators of an index of `ty` take.
fn compared_as(ty: Oid) -> Oid {
    match ty {
        VARCHAR => TEXT,
        CIDR => INET,
        t => t,
    }
}

/// The types that a column of type `to` and one of type `from` that refers to it are converted to so that
/// they can be compared.
pub fn compared(to: Oid, from: Oid) -> [Oid; 2] {
    let [key, own] = [to, from].map(compared_as);
    // The family of `name` knows `text`, but `varchar` counts as text only among its like.
    if (from, to) == (VARCHAR, NAME) {
        return [NAME; 2];
    }
    let known = FAMILIES
        .iter()
        .any(|f| f.contains(&own) && f.contains(&key));
    [key, if known { own } else { key }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BOOL, BPCHAR, NUMERIC, array_type};

    #[test]
    fn a_column_refers_to_what_its_type_is_compared_with() {
        let is = |from, to| can_refer(from, to);
        for (from, to) in [
            (INT8, INT2),
            (INT2, INT8),
            (INT4, NUMERIC),
            (NUMERIC, FLOAT8),
            (FLOAT8, FLOAT4),
            (VARCHAR, TEXT),
            (TEXT, VARCHAR),
            (NAME, VARCHAR),
            (BPCHAR, TEXT),
            (TEXT, BPCHAR),
            (INET, CIDR),
            (TIMESTAMP, DATE),
        ] {
            assert_eq!(is(from, to), Ok(true), "{from} to {to}");
        }
        let arrays = [VARCHAR, TEXT].map(|t| array_type(t).unwrap());
        assert_eq!(is(arrays[0], arrays[0]), Ok(true));
        assert_eq!(is(arrays[0], arrays[1]), Ok(false));
        for (from, to) in [(NUMERIC, INT4), (TEXT, INT4), (INT4, TEXT), (BOOL, INT4)] {
            assert_eq!(is(from, to), Ok(false), "{from} to {to}");
        }
        assert!(is(TIME, TIMETZ).is_err() && is(TIMETZ, TIME) == Ok(false));
        assert!(is(DATE, TIMESTAMPTZ).is_err() && is(TIMESTAMPTZ, TIMESTAMP).is_err());
        assert_eq!(is(TIMESTAMPTZ, TIMESTAMPTZ), Ok(true));
    }

    #[test]
    fn types_that_no_operator_takes_are_converted() {
        assert_eq!(compared(INT8, INT4), [INT8, INT4]);
        assert_eq!(compared(VARCHAR, VARCHAR), [TEXT, TEXT]);
        assert_eq!(compared(VARCHAR, NAME), [TEXT, NAME]);
        assert_eq!(compared(NAME, VARCHAR), [NAME, NAME]);
        assert_eq!(compared(CIDR, INET), [INET, INET]);
        assert_eq!(compared(NUMERIC, INT4), [NUMERIC, NUMERIC]);
    }

    #[test]
    fn actions_have_letters() {
        for l in ["a", "r", "c", "n", "d"] {
            assert_eq!(RefAction::of_letter(l).map(RefAction::letter), Some(l));
        }
        assert_eq!(RefAction::of_letter("x"), None);
        assert!(RefAction::Restrict.only_tests() && !RefAction::SetNull.only_tests());
    }
}
