//! Adding up states of parts of the rows, for the aggregates whose result
//! is then exactly that of all rows in one state.

use std::cmp::Ordering;

use super::pick::{Kept, Pick};
use super::state::State;
use crate::error::{ExecError, Result};
use crate::expr::{AggExpr, AggFunc};
use crate::scalar::numeric;
use crate::types::TypeKind as T;

/// Whether the states of `a` over an argument of type `kind` add up:
/// integers and decimals do, whatever the order; floats do not, nor does an
/// aggregate that keeps its rows, or picks among values that compare equal
/// and differ (`1.0` and `1.00`).
pub(super) fn merges(a: &AggExpr, kind: Option<T>) -> bool {
    use AggFunc as F;
    let whole = matches!(kind, Some(T::Int2 | T::Int4 | T::Int8));
    !a.distinct
        && match a.func {
            F::CountStar | F::Count | F::BoolAnd | F::BoolOr => true,
            F::Sum | F::Avg => whole || kind == Some(T::Numeric),
            F::BitAnd | F::BitOr | F::BitXor => whole,
            F::Min | F::Max => {
                whole
                    || matches!(
                        kind,
                        Some(
                            T::Date
                                | T::Oid
                                | T::Time
                                | T::Timestamp
                                | T::TimestampTz
                                | T::Text
                                | T::Varchar
                        )
                    )
            }
            _ => false,
        }
}

impl State {
    /// The string bytes groups `from..to` hold.
    pub(super) fn strings(&self, from: usize, to: usize) -> usize {
        match self {
            State::Pick(Pick {
                vals: Kept::Bytes(v, _),
                ..
            }) => v[from..to].iter().map(Vec::len).sum(),
            _ => 0,
        }
    }

    /// Adds group `from + i` of `other` to group `gid[i]`, for each of `gid`.
    pub(super) fn merge(&mut self, other: &State, from: usize, gid: &[u32]) -> Result<()> {
        let pairs = gid.iter().enumerate().map(|(i, &g)| (from + i, g as usize));
        match (self, other) {
            (State::Count { n, .. }, State::Count { n: m, .. }) => {
                pairs.for_each(|(o, g)| n[g] += m[o]);
            }
            (State::Int { sum, n, .. }, State::Int { sum: s, n: m, .. }) => {
                for (o, g) in pairs {
                    sum[g] += s[o];
                    n[g] += m[o];
                }
            }
            (State::Num { sum, n, .. }, State::Num { sum: s, n: m, .. }) => {
                for (o, g) in pairs.filter(|&(o, _)| m[o] > 0) {
                    sum[g] = numeric::add(sum[g], s[o])?;
                    n[g] += m[o];
                }
            }
            (State::Bool { and, v }, State::Bool { v: w, .. }) => {
                // 1 is false and 2 true: "and" is the lesser, "or" the greater.
                for (o, g) in pairs {
                    v[g] = match (v[g], w[o]) {
                        (0, x) | (x, 0) => x,
                        (x, y) if *and => x.min(y),
                        (x, y) => x.max(y),
                    };
                }
            }
            (State::Bits(func, v), State::Bits(_, w)) => {
                for (o, g) in pairs {
                    v[g] = match (v[g], w[o]) {
                        (Some(x), Some(y)) => Some(match func {
                            AggFunc::BitAnd => x & y,
                            AggFunc::BitOr => x | y,
                            _ => x ^ y,
                        }),
                        (x, y) => x.or(y),
                    };
                }
            }
            (State::Pick(p), State::Pick(q)) => return p.merge(q, pairs),
            _ => return Err(ExecError::unsupported("adding up these states")),
        }
        Ok(())
    }
}

impl Pick {
    fn merge(&mut self, other: &Pick, pairs: impl Iterator<Item = (usize, usize)>) -> Result<()> {
        let wins = match self.func {
            AggFunc::Max => Ordering::Greater,
            _ => Ordering::Less,
        };
        let set = &mut self.set;
        let pairs = pairs.filter(|&(o, _)| other.set[o]);
        match (&mut self.vals, &other.vals) {
            (Kept::Ints(v), Kept::Ints(w)) => {
                for (o, g) in pairs {
                    if !set[g] || w[o].cmp(&v[g]) == wins {
                        (v[g], set[g]) = (w[o], true);
                    }
                }
            }
            (Kept::Bytes(v, heap), Kept::Bytes(w, _)) => {
                for (o, g) in pairs {
                    if !set[g] || w[o].cmp(&v[g]) == wins {
                        let before = v[g].capacity();
                        v[g].clear();
                        v[g].extend_from_slice(&w[o]);
                        *heap += v[g].capacity() - before;
                        set[g] = true;
                    }
                }
            }
            _ => return Err(ExecError::unsupported("adding up these values")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::Column;
    use crate::expr::Expr;
    use crate::types::{Datum, SqlType};

    /// What adds up to the very answer of one state, by what a wrong yes would change.
    #[test]
    fn only_exact_aggregates_are_added_up() {
        use AggFunc as F;
        let of = |f, ty| merges(&AggExpr::new(f, Some(Expr::Column(0))), Some(ty));
        assert!(merges(&AggExpr::new(F::CountStar, None), None));
        for ty in [T::Int2, T::Int4, T::Int8] {
            for f in [F::Sum, F::Avg, F::BitAnd, F::BitOr, F::BitXor, F::Min] {
                assert!(of(f, ty), "{f:?} of {ty:?}");
            }
        }
        assert!(of(F::Count, T::Float8) && of(F::BoolAnd, T::Bool) && of(F::BoolOr, T::Bool));
        assert!(of(F::Sum, T::Numeric) && of(F::Avg, T::Numeric));
        for ty in [T::Date, T::Oid, T::Time, T::Timestamp, T::Text, T::Varchar] {
            assert!(of(F::Min, ty) && of(F::Max, ty), "{ty:?}");
        }
        // The order of additions, or which of two equal values is met first, tells.
        assert!(!of(F::Sum, T::Float8) && !of(F::Avg, T::Float4) && !of(F::ArrayAgg, T::Int4));
        for ty in [T::Float8, T::Numeric, T::Bpchar, T::Interval] {
            assert!(!of(F::Max, ty), "{ty:?}");
        }
        let mut once = AggExpr::new(F::Count, Some(Expr::Column(0)));
        once.distinct = true;
        assert!(!merges(&once, Some(T::Int4)));
    }

    /// The strings a merge may copy are known before.
    #[test]
    fn strings_are_charged_before_they_are_copied() {
        let of = |f, words: &[&str]| {
            let words: Vec<Datum> = words.iter().map(|w| Datum::Text((*w).into())).collect();
            let col = Column::from_datums(SqlType::TEXT, &words).unwrap();
            let all: Vec<u32> = (0..words.len() as u32).collect();
            let mut s = State::new(f, Some(SqlType::TEXT)).unwrap();
            s.resize(words.len());
            s.update(Some(&col), None, &all, &all).unwrap();
            s
        };
        let (mut a, b) = (
            of(AggFunc::Max, &["b", "x"]),
            of(AggFunc::Max, &["cde", "f", "gh"]),
        );
        assert_eq!(
            (b.strings(0, 3), b.strings(1, 3), b.strings(1, 1)),
            (6, 3, 0)
        );
        a.merge(&b, 0, &[0, 1]).unwrap();
        a.merge(&b, 1, &[0, 1]).unwrap();
        let State::Pick(Pick {
            vals: Kept::Bytes(v, held),
            ..
        }) = &a
        else {
            unreachable!("strings are kept as such");
        };
        assert_eq!(*held, v.iter().map(Vec::capacity).sum::<usize>());
        let got = a.finish(0, 2, SqlType::TEXT).unwrap();
        let want = [Datum::Text("f".into()), Datum::Text("x".into())];
        assert_eq!(got, Column::from_datums(SqlType::TEXT, &want).unwrap());
        assert_eq!(
            State::new(AggFunc::CountStar, None).unwrap().strings(0, 0),
            0
        );
    }
}
