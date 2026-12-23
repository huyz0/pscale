//! What a path compares and asks: true, false or, for an error, unknown.

use std::cmp::Ordering;

use super::direct::Direct;
use super::{Fault, Found, Run, Seq, Value};
use crate::expr::BinaryOp;
use crate::scalar::jsonpath::{Id, Op, matcher_flags};
use crate::scalar::patterns::matching;
use crate::types::jsonb::number::{order, short, short_order};
use crate::types::jsonb::{Shape, Tag};

/// Unknown is `None`.
pub(super) type Truth = Option<bool>;

impl<'r> Run<'r, '_, '_> {
    /// Whether the predicate at `id` holds for `v`; what stands behind it is
    /// not looked at (`executeBoolItem`).
    pub(super) fn holds(&mut self, id: Id, v: Value<'r>) -> Found<Truth> {
        if let Op::Compare(op, a, b) = self.path.node(id).op
            && let Some(one) = self.one_pair((a, Some(b)), v, true)
        {
            self.steps(1)?;
            return Ok(one.map_or(Some(false), |(a, b)| compare(op, a, b)));
        }
        self.deeper(|run| run.truth(id, v))
    }

    /// Whether `v` passes the part at `id`, if that is a filter which
    /// compares two values that [`Run::direct`] finds.
    #[inline]
    pub(super) fn passes(&mut self, id: Id, v: Value<'r>, unwrap: bool) -> Option<bool> {
        let Op::Filter(is) = self.path.node(id).op else {
            return None;
        };
        let Op::Compare(op, a, b) = self.path.node(is).op else {
            return None;
        };
        if unwrap && v.container(Shape::Array).is_some() {
            return None;
        }
        let around = std::mem::replace(&mut self.current, v);
        let one = self.one_pair((a, Some(b)), v, true);
        self.current = around;
        Some(one?.is_some_and(|(a, b)| compare(op, a, b) == Some(true)))
    }

    fn truth(&mut self, id: Id, v: Value<'r>) -> Found<Truth> {
        Ok(match self.path.node(id).op {
            Op::And(a, b) => match self.holds(a, v)? {
                Some(false) => Some(false),
                a => match self.holds(b, v)? {
                    Some(true) => a,
                    b => b,
                },
            },
            Op::Or(a, b) => match self.holds(a, v)? {
                Some(true) => Some(true),
                a => match self.holds(b, v)? {
                    Some(false) => a,
                    b => b,
                },
            },
            Op::Not(a) => self.holds(a, v)?.map(|t| !t),
            Op::IsUnknown(a) => Some(self.holds(a, v)?.is_none()),
            Op::Exists(a) => self.quietly(|run| run.has_any(a, v))?,
            Op::Compare(op, a, b) => {
                self.all_pairs((a, Some(b)), v, true, |run, a, b| run.compared(op, a, b))?
            }
            Op::StartsWith(a, b) => self.pairs((a, Some(b)), v, false, |_, a, b| {
                Ok(match (a.text(), b.text()) {
                    (Some(a), Some(b)) => Some(a.starts_with(b)),
                    _ => None,
                })
            })?,
            Op::LikeRegex(a, pattern, flags) => {
                let flags = matcher_flags(flags)?;
                self.pairs((a, None), v, false, |run, a, _| {
                    let Some(text) = a.text() else {
                        return Ok(None);
                    };
                    let pattern = run.path.bytes(pattern);
                    let found = matching(run.env, pattern, flags, text, |m| m.any())?;
                    Ok(Some(found))
                })?
            }
            op => unreachable!("{op:?} is no predicate"),
        })
    }

    /// Whether the path from `id` on has a value for `v`. In strict mode all
    /// are looked at, as one may be an error.
    pub(super) fn has_any(&mut self, id: Id, v: Value<'r>) -> Found<bool> {
        let lax = self.path.lax;
        if lax {
            return self.item(Some(id), v, None, lax);
        }
        let mut seq = Seq::default();
        let done = self.item(Some(id), v, Some(&mut seq), lax);
        let some = !seq.values().is_empty();
        self.kept.give(seq);
        done.map(|_| some)
    }

    /// Runs `f`, for whose errors that may be hidden there is `None`.
    fn quietly<T>(&mut self, f: impl FnOnce(&mut Self) -> Found<T>) -> Found<Option<T>> {
        let throws = std::mem::replace(&mut self.throws, false);
        let result = f(self);
        self.throws = throws;
        match result {
            Ok(v) => Ok(Some(v)),
            Err(Fault::Hidden) => Ok(None),
            Err(raised) => Err(raised),
        }
    }

    /// The values of an operand; arrays stand for their elements in lax mode
    /// if `unwrap` (`executeItemOptUnwrapResult`).
    pub(super) fn operand(
        &mut self,
        id: Id,
        v: Value<'r>,
        unwrap: bool,
        seq: &mut Seq<'r>,
    ) -> Found<()> {
        let lax = self.path.lax;
        self.item(Some(id), v, Some(seq), lax)?;
        let array = |v: &Value<'r>| v.container(Shape::Array).is_some();
        if !(unwrap && lax && seq.values().iter().any(array)) {
            return Ok(());
        }
        let all = std::mem::take(seq);
        let mut done = Ok(true);
        for v in all.values() {
            done = match v.container(Shape::Array) {
                Some(of) => self.each(of, None, Some(seq), false),
                None => self.kept.push(seq, *v).map(|()| true).map_err(Fault::from),
            };
            if done.is_err() {
                break;
            }
        }
        self.kept.give(all);
        done.map(|_| ())
    }

    /// Whether `is` holds for a value of one operand and one of the other;
    /// without another, for one alone (`executePredicate`).
    fn pairs(
        &mut self,
        (a, b): (Id, Option<Id>),
        v: Value<'r>,
        unwrap: bool,
        is: impl Fn(&mut Self, Value<'r>, Value<'r>) -> Found<Truth>,
    ) -> Found<Truth> {
        if let Some(one) = self.one_pair((a, b), v, unwrap) {
            self.steps(1)?;
            return match one {
                Some((a, b)) => is(self, a, b),
                None => Ok(Some(false)),
            };
        }
        self.all_pairs((a, b), v, unwrap, is)
    }

    fn all_pairs(
        &mut self,
        (a, b): (Id, Option<Id>),
        v: Value<'r>,
        unwrap: bool,
        is: impl Fn(&mut Self, Value<'r>, Value<'r>) -> Found<Truth>,
    ) -> Found<Truth> {
        let (mut left, mut right) = (Seq::default(), Seq::default());
        let read = self.quietly(|run| {
            run.operand(a, v, true, &mut left)?;
            match b {
                Some(b) => run.operand(b, v, unwrap, &mut right),
                None => Ok(run.kept.push(&mut right, v)?),
            }
        });
        let result = match read {
            Ok(Some(())) => self.any_pair(&left, &right, is),
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        self.kept.give(left);
        self.kept.give(right);
        result
    }

    /// The only pair of values that the operands have, or that there is none
    /// as one of them has no value.
    #[inline]
    fn one_pair(
        &mut self,
        (a, b): (Id, Option<Id>),
        v: Value<'r>,
        unwrap: bool,
    ) -> Option<Option<(Value<'r>, Value<'r>)>> {
        // An array may stand for its elements.
        let one = |d, unwrap: bool| match d {
            Direct::One(v) if unwrap && v.container(Shape::Array).is_some() => None,
            Direct::One(v) => Some(Some(v)),
            Direct::Nothing => Some(None),
            Direct::Unknown => None,
        };
        let lax = self.path.lax;
        let a = one(self.direct(a, v), lax)?;
        let b = match b {
            // What the other one leads to may be an error.
            Some(b) => one(self.direct(b, v), lax && unwrap)?,
            None => Some(v),
        };
        Some(a.zip(b))
    }

    fn any_pair(
        &mut self,
        left: &Seq<'r>,
        right: &Seq<'r>,
        is: impl Fn(&mut Self, Value<'r>, Value<'r>) -> Found<Truth>,
    ) -> Found<Truth> {
        let lax = self.path.lax;
        let mut result = Some(false);
        for a in left.values() {
            self.steps(right.values().len())?;
            for b in right.values() {
                match is(self, *a, *b)? {
                    // In strict mode the others may still be errors, which
                    // in lax mode one that holds outweighs.
                    Some(true) if lax => return Ok(Some(true)),
                    Some(true) => result = Some(true),
                    None if !lax => return Ok(None),
                    None => result = None,
                    Some(false) => {}
                }
            }
        }
        Ok(result)
    }
}

/// `compareItems` of values that documents have.
#[inline]
pub(super) fn compare(op: BinaryOp, a: Value<'_>, b: Value<'_>) -> Truth {
    if let (Value::Of(x, a), Value::Of(y, b)) = (a, b)
        && let (Some(a), Some(b)) = (short(x, a), short(y, b))
        && let Some(order) = short_order(a, b)
    {
        return Some(is(op, order));
    }
    let order = match (a.number(), b.number()) {
        (Some(a), Some(b)) => order(a, b),
        _ => match (a.tag()?, b.tag()?) {
            (Tag::String, Tag::String) if op == BinaryOp::Eq => return Some(a.text() == b.text()),
            (Tag::String, Tag::String) => a.text().cmp(&b.text()),
            (Tag::Null, Tag::Null) => Ordering::Equal,
            (Tag::Null, _) | (_, Tag::Null) => return Some(op == BinaryOp::Ne),
            (a @ (Tag::True | Tag::False), b @ (Tag::True | Tag::False)) => {
                (a == Tag::True).cmp(&(b == Tag::True))
            }
            _ => return None,
        },
    };
    Some(is(op, order))
}

#[inline]
pub(super) fn is(op: BinaryOp, order: Ordering) -> bool {
    match op {
        BinaryOp::Eq => order.is_eq(),
        BinaryOp::Ne => order.is_ne(),
        BinaryOp::Lt => order.is_lt(),
        BinaryOp::Le => order.is_le(),
        BinaryOp::Gt => order.is_gt(),
        _ => order.is_ge(),
    }
}
