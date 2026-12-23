//! What a sort that keeps its first rows only tells the scan below it: rows whose first key sorts
//! after that of the last row kept will not be among them, so the scan need not read them whole.

use std::cmp::Ordering;

use super::order::compare_at;
use crate::batch::{Column, Values};
use crate::plan::SortKey;

/// The rows still wanted: those that `key` puts before the value in `last`, or level with it.
#[derive(Clone, Debug)]
pub struct Cut {
    /// The column compared, by its place in the output of the operator that is told.
    pub(super) column: usize,
    /// The direction, and where nulls go.
    pub(super) key: SortKey,
    /// The value to compare with: one row.
    pub(super) last: Column,
}

impl Cut {
    /// Leaves in `sel` those of its rows of `c` that are wanted, or, if `all`, puts there those of
    /// all `n`.
    pub(super) fn keep(&self, c: &Column, n: usize, sel: &mut Vec<u32>, all: bool) {
        // Whether a value may stay is decided without a branch: most batches have few that do.
        macro_rules! plain {
            ($v:ident, $last:ident) => {{
                let (v, last) = (&$v[..n], $last[0]);
                match self.key.descending {
                    true => retain(n, sel, all, |i| v[i] >= last),
                    false => retain(n, sel, all, |i| v[i] <= last),
                }
            }};
        }
        if c.validity.is_none() && self.last.is_valid(0) {
            match (&c.values, &self.last.values) {
                (Values::I32(v), Values::I32(last)) => return plain!(v, last),
                (Values::I64(v), Values::I64(last)) => return plain!(v, last),
                // A NaN is above every number, and so needs the comparison below.
                (Values::F64(v), Values::F64(last)) if !last[0].is_nan() => {
                    let (v, last) = (&v[..n], last[0]);
                    return match self.key.descending {
                        true => retain(n, sel, all, |i| v[i] >= last || v[i].is_nan()),
                        false => retain(n, sel, all, |i| v[i] <= last),
                    };
                }
                _ => {}
            }
        }
        retain(n, sel, all, |i| {
            compare_at(c, i, &self.last, 0, &self.key) != Ordering::Greater
        });
    }
}

/// The rows of `sel`, or of all `n`, that `stays` holds for.
#[inline]
fn retain(n: usize, sel: &mut Vec<u32>, all: bool, stays: impl Fn(usize) -> bool) {
    if !all {
        return sel.retain(|&i| stays(i as usize));
    }
    sel.clear();
    sel.resize(n, 0);
    let mut kept = 0;
    for i in 0..n {
        sel[kept] = i as u32;
        kept += usize::from(stays(i));
    }
    sel.truncate(kept);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::Expr;
    use crate::types::{Datum, SqlType, TypeKind};

    /// Every value as the last one kept, in each direction and place of nulls: what stays is what
    /// the sort's own comparison puts no later than it.
    #[test]
    fn keeps_what_does_not_sort_after_the_last() {
        let ints = |f: fn(i64) -> Datum| [3, -1, 0, 3, i64::from(i32::MAX), 7].map(f).to_vec();
        let floats = [1.5, -0.0, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let texts = ["b", "", "a", "bb"].map(|s| Datum::Text(s.into()));
        let of = [
            (TypeKind::Int4, ints(|i| Datum::Int4(i as i32))),
            (TypeKind::Int8, ints(Datum::Int8)),
            (TypeKind::Float8, floats.map(Datum::Float8).to_vec()),
            (TypeKind::Text, texts.to_vec()),
        ];
        for (kind, mut values) in of {
            for nulls in [false, true] {
                if nulls {
                    values.insert(2, Datum::Null);
                }
                let (c, n) = (
                    Column::from_datums(SqlType::of(kind), &values).unwrap(),
                    values.len(),
                );
                for case in 0..n * 4 {
                    let key = SortKey {
                        expr: Expr::Column(0),
                        descending: case % 2 == 1,
                        nulls_first: case / 2 % 2 == 1,
                    };
                    let last = c.gather(&[(case / 4) as u32]);
                    let cut = Cut {
                        column: 0,
                        key,
                        last,
                    };
                    let stays =
                        |i: &u32| compare_at(&c, *i as usize, &cut.last, 0, &cut.key).is_le();
                    let mut sel = vec![9; 3];
                    cut.keep(&c, n, &mut sel, true);
                    let expected: Vec<u32> = (0..n as u32).filter(stays).collect();
                    assert_eq!(sel, expected, "{kind:?} case {case} nulls {nulls}");
                    let mut odd: Vec<u32> = (1..n as u32).step_by(2).collect();
                    cut.keep(&c, n, &mut odd, false);
                    let expected: Vec<u32> = (1..n as u32).step_by(2).filter(stays).collect();
                    assert_eq!(odd, expected, "{kind:?} case {case} nulls {nulls}, some");
                }
            }
        }
    }
}
