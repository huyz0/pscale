//! One group's states updated a batch at a time: with a single group (no
//! `GROUP BY`, or only one group so far) every row folds into group 0, so
//! the state is kept in locals over the batch instead of loaded and stored
//! by group number per row. Each loop folds the rows in the same order as
//! `State::update`, so the results, and the first row an error names, are
//! the same.

use super::accum::float8_accum;
use super::pick::{Kept, byte_order};
use super::state::State;
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::expr::AggFunc;
use crate::types::float8_cmp;

impl State {
    /// Folds `rows` of `arg` into group 0 when the state has exactly one
    /// group and a loop for its kind; false when `update` must do it.
    pub(super) fn update_single(&mut self, arg: Option<&Column>, rows: &[u32]) -> Result<bool> {
        let Some(c) = arg else {
            return Ok(match self {
                State::Count { n, .. } if n.len() == 1 => {
                    n[0] += rows.len() as i64;
                    true
                }
                _ => false,
            });
        };
        let live = rows.iter().map(|&r| r as usize).filter(|&r| c.is_valid(r));
        match self {
            State::Count { star, n } if n.len() == 1 => {
                n[0] += match &c.validity {
                    Some(valid) if !*star => {
                        rows.iter().map(|&r| i64::from(valid.get(r as usize))).sum()
                    }
                    _ => rows.len() as i64,
                };
            }
            State::Int { sum, n, .. } if n.len() == 1 => {
                let (mut s, mut k) = (sum[0], n[0]);
                // Of the narrow ones a batch adds up in 64 bits.
                match &c.values {
                    Values::I16(v) => k += total(c, v, rows, |t: i64| s += i128::from(t)),
                    Values::I32(v) => k += total(c, v, rows, |t: i64| s += i128::from(t)),
                    Values::I64(v) => k += total(c, v, rows, |t: i128| s += t),
                    _ => return Ok(false),
                }
                (sum[0], n[0]) = (s, k);
            }
            State::FloatAvg { n, sx, sxx } if n.len() == 1 => {
                let Values::F64(v) = &c.values else {
                    return Ok(false);
                };
                let (mut a, mut b, mut q) = (n[0], sx[0], sxx[0]);
                for r in live {
                    float8_accum(&mut a, &mut b, &mut q, v[r])?;
                }
                (n[0], sx[0], sxx[0]) = (a, b, q);
            }
            State::Pick(p) if p.set.len() == 1 && matches!(p.func, AggFunc::Min | AggFunc::Max) => {
                // A tie keeps the newer value, as in `update`.
                let max = p.func == AggFunc::Max;
                let keep = |o: std::cmp::Ordering| if max { o.is_ge() } else { o.is_le() };
                let set = &mut p.set;
                match (&mut p.vals, &c.values) {
                    (Kept::Ints(o), Values::I64(v)) => {
                        extreme(c, v, rows, max, (&mut o[0], &mut set[0]));
                    }
                    (Kept::Ints(o), Values::I32(v)) => {
                        extreme(c, v, rows, max, (&mut o[0], &mut set[0]));
                    }
                    (Kept::Ints(o), Values::I16(v)) => {
                        extreme(c, v, rows, max, (&mut o[0], &mut set[0]));
                    }
                    (Kept::Floats(o), Values::F64(v)) => {
                        for r in live {
                            if !set[0] || keep(float8_cmp(v[r], o[0])) {
                                (o[0], set[0]) = (v[r], true);
                            }
                        }
                    }
                    (Kept::Bytes(o, heap), Values::Bytes { .. }) if c.ty.kind.is_comparable() => {
                        let compare = byte_order(c.ty.kind);
                        // The batch's winner is kept as a row and copied once.
                        let mut best: Option<usize> = None;
                        for r in live {
                            let x = c.values.bytes(r);
                            let held = match best {
                                Some(b) => c.values.bytes(b),
                                None if set[0] => &o[0],
                                None => {
                                    best = Some(r);
                                    continue;
                                }
                            };
                            if keep(compare(x, held)) {
                                best = Some(r);
                            }
                        }
                        if let Some(b) = best {
                            let before = o[0].capacity();
                            o[0].clear();
                            o[0].extend_from_slice(c.values.bytes(b));
                            *heap += o[0].capacity() - before;
                            set[0] = true;
                        }
                    }
                    _ => return Ok(false),
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// Hands `add` the sum of `v`, the values of `c`, over those of `rows` that are not null, and
/// says how many they are. `T` holds the sum of as many as a column can have.
fn total<V: Copy, T: From<V> + From<bool> + std::ops::Mul<Output = T> + std::iter::Sum>(
    c: &Column,
    v: &[V],
    rows: &[u32],
    add: impl FnOnce(T),
) -> i64 {
    match &c.validity {
        // The rows are distinct: as many as there are, they are all.
        None if rows.len() == v.len() => add(v.iter().map(|&x| T::from(x)).sum()),
        None => add(rows.iter().map(|&r| T::from(v[r as usize])).sum()),
        Some(valid) => {
            // Without a branch, as which rows are null is seldom foreseen.
            let mut n = 0;
            add(rows
                .iter()
                .map(|&r| {
                    let there = valid.get(r as usize);
                    n += i64::from(there);
                    T::from(v[r as usize]) * T::from(there)
                })
                .sum());
            return n;
        }
    }
    rows.len() as i64
}

/// Takes the largest, or smallest, of `v`, the values of `c` on those of `rows` that are not
/// null, into the one held so far, if one is.
fn extreme<V: Copy + Ord>(
    c: &Column,
    v: &[V],
    rows: &[u32],
    max: bool,
    (held, set): (&mut i64, &mut bool),
) where
    i64: From<V>,
{
    let live = || {
        let rows = rows.iter().map(|&r| r as usize);
        rows.filter(|&r| c.is_valid(r)).map(|r| v[r])
    };
    let whole = c.validity.is_none() && rows.len() == v.len();
    let best = match (whole, max) {
        (true, true) => v.iter().copied().max(),
        (true, false) => v.iter().copied().min(),
        (false, true) => live().max(),
        (false, false) => live().min(),
    };
    if let Some(x) = best.map(i64::from) {
        *held = match (*set, max) {
            (false, _) => x,
            (true, true) => x.max(*held),
            (true, false) => x.min(*held),
        };
        *set = true;
    }
}
