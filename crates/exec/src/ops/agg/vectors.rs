//! `sum` and `avg` of pgvector's `vector`: `vector_add`, which rounds each step to `real`, and
//! `vector_accum`, which adds up in double precision.

use super::state::mismatch;
use crate::batch::{Column, Values, offset};
use crate::error::Result;
use crate::scalar::ops::float_overflow;
use crate::scalar::vector::{Vector, check_element, check_expected, check_same};
use crate::types::TypeKind;

/// The sums of every group.
pub(super) struct Sums {
    avg: bool,
    /// The elements' sums; none of a group without values.
    pub(super) sums: Vec<Vec<f64>>,
    pub(super) n: Vec<i64>,
    /// The bytes that the sums hold.
    heap: usize,
}

impl Sums {
    pub(super) fn new(avg: bool) -> Sums {
        Sums {
            avg,
            sums: Vec::new(),
            n: Vec::new(),
            heap: 0,
        }
    }

    pub(super) fn resize(&mut self, groups: usize) {
        self.sums.resize_with(groups, Vec::new);
        self.n.resize(groups, 0);
    }

    pub(super) fn bytes(&self) -> usize {
        self.sums.capacity() * size_of::<Vec<f64>>() + self.n.capacity() * 8 + self.heap
    }

    /// Copies the one group of `from` to group `g`, which is empty.
    pub(super) fn put(&mut self, g: usize, from: &Sums) {
        self.sums[g].clone_from(&from.sums[0]);
        self.heap += self.sums[g].capacity() * 8;
        self.n[g] = from.n[0];
    }

    /// Empties the one group.
    pub(super) fn restart(&mut self) {
        (self.sums[0], self.heap) = (Vec::new(), 0);
        self.n[0] = 0;
    }

    /// Adds each value of `c` on `rows`, none of them null, to its group.
    pub(super) fn update(
        &mut self,
        c: &Column,
        rows: impl Iterator<Item = usize>,
        gid: &[u32],
    ) -> Result<()> {
        if c.ty.kind != TypeKind::Vector {
            return Err(mismatch(c));
        }
        for r in rows {
            let g = gid[r] as usize;
            let (v, sum) = (Vector::of(c.values.bytes(r)), &mut self.sums[g]);
            self.n[g] += 1;
            if self.n[g] == 1 {
                sum.reserve_exact(v.dims());
                sum.extend(v.elements().map(f64::from));
                self.heap += sum.capacity() * 8;
                continue;
            }
            let dims = sum.len();
            let each = sum.iter_mut().zip(v.elements());
            if self.avg {
                check_expected(dims as i32, v.dims())?;
                each.for_each(|(s, x)| *s += f64::from(x));
            } else {
                check_same(dims, v.dims())?;
                // The sum of two `real`s in double precision rounds to theirs.
                each.for_each(|(s, x)| *s = f64::from((*s + f64::from(x)) as f32));
                if sum.iter().any(|s| s.is_infinite()) {
                    return Err(float_overflow());
                }
            }
        }
        Ok(())
    }

    /// The results of the groups `from..to`; `flag` says of each whether it has one.
    pub(super) fn finish(
        &self,
        from: usize,
        to: usize,
        flag: &mut dyn FnMut(bool),
    ) -> Result<Values> {
        let mut offsets = Vec::with_capacity(to - from + 1);
        offsets.push(0);
        let sums = &self.sums[from..to];
        let mut data = Vec::with_capacity(4 * sums.iter().map(Vec::len).sum::<usize>());
        for (sum, &n) in sums.iter().zip(&self.n[from..to]) {
            flag(n > 0);
            let of = if self.avg { n as f64 } else { 1.0 };
            for s in sum {
                let v = (s / of) as f32;
                check_element(v)?;
                data.extend_from_slice(&v.to_le_bytes());
            }
            offsets.push(offset(data.len())?);
        }
        Ok(Values::Bytes { offsets, data })
    }
}
