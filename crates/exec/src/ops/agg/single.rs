//! One group's states updated a batch at a time: with a single group (no
//! `GROUP BY`, or only one group so far) every row folds into group 0, so
//! the state is kept in locals over the batch instead of loaded and stored
//! by group number per row. Each loop folds the rows in the same order as
//! `State::update`, so the results, and the first row an error names, are
//! the same.

use super::accum::float8_accum;
use super::pick::Kept;
use super::state::State;
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::expr::AggFunc;
use crate::types::{TypeKind, bpchar_trim, float8_cmp};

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
                n[0] += if *star { rows.len() } else { live.count() } as i64;
            }
            State::Int { sum, n, .. } if n.len() == 1 => {
                let (mut s, mut k) = (sum[0], n[0]);
                macro_rules! acc {
                    ($v:expr) => {
                        for r in live {
                            s += i128::from($v[r]);
                            k += 1;
                        }
                    };
                }
                match &c.values {
                    Values::I16(v) => acc!(v),
                    Values::I32(v) => acc!(v),
                    Values::I64(v) => acc!(v),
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
            State::Pick(p) if p.set.len() == 1 && p.func != AggFunc::AnyValue => {
                // A tie keeps the newer value, as in `update`.
                let max = p.func == AggFunc::Max;
                let keep = |o: std::cmp::Ordering| if max { o.is_ge() } else { o.is_le() };
                let set = &mut p.set;
                match (&mut p.vals, &c.values) {
                    (Kept::Ints(o), Values::I64(v)) => {
                        for r in live {
                            if !set[0] || keep(v[r].cmp(&o[0])) {
                                (o[0], set[0]) = (v[r], true);
                            }
                        }
                    }
                    (Kept::Floats(o), Values::F64(v)) => {
                        for r in live {
                            if !set[0] || keep(float8_cmp(v[r], o[0])) {
                                (o[0], set[0]) = (v[r], true);
                            }
                        }
                    }
                    (Kept::Bytes(o, heap), Values::Bytes { .. }) => {
                        let padded = c.ty.kind == TypeKind::Bpchar;
                        fn key(b: &[u8], padded: bool) -> &[u8] {
                            if padded { bpchar_trim(b) } else { b }
                        }
                        // The batch's winner is kept as a row and copied once.
                        let mut best: Option<usize> = None;
                        for r in live {
                            let x = key(c.values.bytes(r), padded);
                            let held = match best {
                                Some(b) => key(c.values.bytes(b), padded),
                                None if set[0] => key(&o[0], padded),
                                None => {
                                    best = Some(r);
                                    continue;
                                }
                            };
                            if keep(x.cmp(held)) {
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
