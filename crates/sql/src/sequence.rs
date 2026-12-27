//! Sequences: what one is defined as, and which numbers follow which (`sequence.c`).

use crate::error::{SqlError, SqlState};
use crate::types::{INT2, INT4, Oid};

/// What a sequence counts by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SequenceParams {
    /// `int2`, `int4` or `int8`.
    pub ty: Oid,
    /// The first number.
    pub start: i64,
    /// What each is more than the one before; not zero.
    pub increment: i64,
    /// The least.
    pub min: i64,
    /// The greatest.
    pub max: i64,
    /// How many a session takes at a time.
    pub cache: i64,
    /// Whether it begins again after the last.
    pub cycle: bool,
}

/// How far a sequence is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequenceState {
    /// The last number given, or the first to be.
    pub last: i64,
    /// Whether that was given.
    pub called: bool,
}

/// The column whose sequence one is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SequenceOwner {
    /// Its table.
    pub table: u32,
    /// Its ordinal.
    pub column: usize,
    /// Whether numbers are always generated, if it is an identity column, which nothing parts from
    /// its sequence.
    pub identity: Option<bool>,
}

/// A sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceDef {
    /// Its id (`pg_class.oid`).
    pub id: u32,
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// What it counts by.
    pub params: SequenceParams,
    /// Whose it is.
    pub owner: Option<SequenceOwner>,
    /// The number of its state, another one whenever a command changes that (`relfilenode`): its id at first.
    pub storage: u32,
}

/// The least and the greatest number of a type.
pub(crate) fn bounds(ty: Oid) -> (i64, i64) {
    match ty {
        INT2 => (i16::MIN.into(), i16::MAX.into()),
        INT4 => (i32::MIN.into(), i32::MAX.into()),
        _ => (i64::MIN, i64::MAX),
    }
}

impl SequenceParams {
    /// The number after `state`'s; none past the last.
    pub fn next(&self, state: SequenceState) -> Option<i64> {
        if !state.called {
            return Some(state.last);
        }
        let next = state.last.checked_add(self.increment);
        match next.filter(|n| (self.min..=self.max).contains(n)) {
            None if self.cycle && self.increment > 0 => Some(self.min),
            None if self.cycle => Some(self.max),
            next => next,
        }
    }

    /// Goes `n` numbers on from `state`, or as many as there are: where that is, and how many.
    pub fn skip(&self, state: SequenceState, n: usize) -> (SequenceState, usize) {
        let mut at = state;
        for i in 0..n {
            let Some(last) = self.next(at) else {
                return (at, i);
            };
            at = SequenceState { last, called: true };
        }
        (at, n)
    }

    /// The error of `nextval` past the last number of sequence `name`.
    pub fn exhausted(&self, name: &str) -> SqlError {
        let (what, limit) = match self.increment > 0 {
            true => ("maximum", self.max),
            false => ("minimum", self.min),
        };
        SqlError::new(
            SqlState::SEQUENCE_GENERATOR_LIMIT_EXCEEDED,
            format!("nextval: reached {what} value of sequence \"{name}\" ({limit})"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(increment: i64, min: i64, max: i64, cycle: bool) -> SequenceParams {
        SequenceParams {
            ty: crate::types::INT8,
            start: min,
            increment,
            min,
            max,
            cache: 1,
            cycle,
        }
    }

    fn given(p: SequenceParams, first: i64, n: usize) -> Vec<Option<i64>> {
        let mut at = SequenceState {
            last: first,
            called: false,
        };
        let mut out = Vec::new();
        for _ in 0..n {
            let next = p.next(at);
            out.push(next);
            if let Some(last) = next {
                at = SequenceState { last, called: true };
            }
        }
        out
    }

    #[test]
    fn numbers_follow_each_other_up_down_and_around() {
        let some = |v: &[i64]| v.iter().map(|v| Some(*v)).collect::<Vec<_>>();
        assert_eq!(given(params(3, 1, 8, true), 4, 5), some(&[4, 7, 1, 4, 7]));
        assert_eq!(given(params(-2, 1, 4, true), 4, 4), some(&[4, 2, 4, 2]));
        assert_eq!(given(params(3, 1, 8, false), 7, 3), [Some(7), None, None]);
        let ends = params(i64::MAX, i64::MIN, i64::MAX, false);
        assert_eq!(
            given(ends, i64::MIN, 4),
            [Some(i64::MIN), Some(-1), Some(i64::MAX - 1), None]
        );
        let down = params(-1, i64::MIN, -1, false);
        assert_eq!(given(down, i64::MIN, 2), [Some(i64::MIN), None]);
    }

    #[test]
    fn a_skip_is_as_many_steps() {
        let p = params(2, 1, 9, false);
        let at = |last, called| SequenceState { last, called };
        assert_eq!(p.skip(at(1, false), 0), (at(1, false), 0));
        assert_eq!(p.skip(at(1, false), 1), (at(1, true), 1));
        assert_eq!(p.skip(at(1, true), 3), (at(7, true), 3));
        assert_eq!(p.skip(at(1, true), 30), (at(9, true), 4));
    }
}
