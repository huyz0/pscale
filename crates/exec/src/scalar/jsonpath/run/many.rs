//! Accessors that lead to more than one value: the elements of an array, the
//! values of an object, those on some levels below, and lists of subscripts.

use super::{Fault, Found, Into, Run, Seq, Value};
use crate::error::SqlState;
use crate::scalar::jsonpath::{Id, Op};
use crate::types::jsonb::JsonbRef;

impl<'r> Run<'r, '_, '_> {
    /// Goes on with each element or value of `of`.
    pub(super) fn each(
        &mut self,
        of: JsonbRef<'r>,
        next: Option<Id>,
        mut into: Into<'_, 'r>,
        unwrap: bool,
    ) -> Found<bool> {
        if next.is_none() {
            let Some(into) = into else {
                return Ok(of.len() > 0);
            };
            for v in of.values() {
                self.kept.push(into, Value::of(v))?;
            }
            return Ok(true);
        }
        let mut some = false;
        for v in of.values() {
            some = self.item(next, Value::of(v), into.as_deref_mut(), unwrap)?;
            if some && into.is_none() {
                break;
            }
        }
        Ok(some)
    }

    /// `**`: goes on with `v` and all that is in it on some levels.
    pub(super) fn any_level(
        &mut self,
        v: Value<'r>,
        next: Option<Id>,
        mut into: Into<'_, 'r>,
        levels: (u32, u32),
    ) -> Found<bool> {
        let ignores = std::mem::replace(&mut self.ignores, true);
        let mut result = Ok(false);
        if levels.0 == 0 {
            result = self.item(next, v, into.as_deref_mut(), self.path.lax);
        }
        let done = match &result {
            Ok(some) => *some && into.is_none(),
            Err(Fault::Raised(_)) => true,
            // Postgres forgets this one where there is more to look at.
            Err(Fault::Hidden) => false,
        };
        if !done
            && let Some(i) = v.item()
            && let Some(of) = i.container()
        {
            result = self.levels(of, next, into, 1, levels);
        }
        self.ignores = ignores;
        result
    }

    /// The same for what is in `of`, which is on `level`.
    fn levels(
        &mut self,
        of: JsonbRef<'r>,
        next: Option<Id>,
        mut into: Into<'_, 'r>,
        level: u32,
        (first, last): (u32, u32),
    ) -> Found<bool> {
        let leaves = first == Op::DEEPEST && last == Op::DEEPEST;
        let mut some = false;
        if level > last {
            return Ok(false);
        }
        for v in of.values() {
            let inner = v.container();
            if level >= first || leaves && inner.is_none() {
                some = self.item(next, Value::of(v), into.as_deref_mut(), self.path.lax)?;
                if some && into.is_none() {
                    return Ok(true);
                }
            }
            if let Some(inner) = inner.filter(|_| level < last) {
                let to = into.as_deref_mut();
                some = self.deeper(|run| run.levels(inner, next, to, level + 1, (first, last)))?;
                if some && into.is_none() {
                    return Ok(true);
                }
            }
        }
        Ok(some)
    }

    /// The places from one subscript to another, of those that are there.
    pub(super) fn subscripts(
        &mut self,
        (from, to): (Id, Option<Id>),
        v: Value<'r>,
    ) -> Found<(i64, i64)> {
        let first = self.subscript(from, v)?;
        let last = match to {
            Some(to) => self.subscript(to, v)?,
            None => first,
        };
        if !self.ignores && (first < 0 || first > last || last >= self.size) {
            return Err(self.fault(SqlState::InvalidSqlJsonSubscript, || {
                "jsonpath array subscript is out of bounds".into()
            }));
        }
        Ok((first.max(0), last.min(self.size - 1)))
    }

    /// `getArrayIndex`
    fn subscript(&mut self, at: Id, v: Value<'r>) -> Found<i64> {
        let mut seq = Seq::default();
        let done = self.item(Some(at), v, Some(&mut seq), self.path.lax);
        let number = seq.single().and_then(Value::number);
        self.kept.give(seq);
        done?;
        let Some(number) = number else {
            return Err(self.fault(SqlState::InvalidSqlJsonSubscript, || {
                "jsonpath array subscript is not a single numeric value".into()
            }));
        };
        let place = number.trunc().filter(|i| i32::try_from(*i).is_ok());
        place.ok_or_else(|| {
            self.fault(SqlState::InvalidSqlJsonSubscript, || {
                "jsonpath array subscript is out of integer range".into()
            })
        })
    }
}
