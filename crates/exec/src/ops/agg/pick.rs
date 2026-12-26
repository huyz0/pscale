//! The aggregates that give one of their values: `min`, `max` and
//! `any_value`, which is the first; and those that combine bit strings or add `money`.

use std::cmp::Ordering;

use super::state::mismatch;
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::expr::AggFunc;
use crate::scalar::bits::Bits;
use crate::scalar::bits_made::same_size;
use crate::scalar::money::out_of_range;
use crate::scalar::numeric;
use crate::types::{Interval, Numeric, SqlType, TypeKind, array, bpchar_trim, float8_cmp};

/// Values by physical kind.
pub(super) enum Kept {
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    Nums(Vec<Numeric>),
    /// `uuid` and `timetz`.
    Wides(Vec<u128>),
    Intervals(Vec<Interval>),
    /// Each group's string, and the bytes all of them hold.
    Bytes(Vec<Vec<u8>>, usize),
}

/// The value each group keeps, if it has one.
pub(super) struct Pick {
    pub(super) func: AggFunc,
    pub(super) vals: Kept,
    pub(super) set: Vec<bool>,
}

impl Pick {
    pub(super) fn new(func: AggFunc, kind: TypeKind) -> Option<Pick> {
        use TypeKind as T;
        let any = func == AggFunc::AnyValue;
        Some(Pick {
            func,
            vals: match kind {
                T::Int2 | T::Int4 | T::Int8 | T::Date | T::Oid => Kept::Ints(Vec::new()),
                T::Time | T::Timestamp | T::TimestampTz | T::Money => Kept::Ints(Vec::new()),
                T::Interval => Kept::Intervals(Vec::new()),
                T::TimeTz => Kept::Wides(Vec::new()),
                T::Bool if any => Kept::Ints(Vec::new()),
                T::Float4 | T::Float8 => Kept::Floats(Vec::new()),
                T::Numeric => Kept::Nums(Vec::new()),
                T::Macaddr | T::Macaddr8 | T::Char if any => Kept::Ints(Vec::new()),
                T::Cidr | T::Bit | T::Varbit | T::Name if any => Kept::Bytes(Vec::new(), 0),
                T::Inet | T::Text | T::Varchar | T::Bpchar | T::Array(_) => {
                    Kept::Bytes(Vec::new(), 0)
                }
                T::Bytea | T::Json | T::Jsonb | T::JsonPath if any => Kept::Bytes(Vec::new(), 0),
                _ if any && kind.is_oid() => Kept::Ints(Vec::new()),
                T::Vector
                | T::Int2Vector
                | T::OidVector
                | T::PgNodeTree
                | T::AclItem
                | T::Bm25Query
                    if any =>
                {
                    Kept::Bytes(Vec::new(), 0)
                }
                T::Record if any => Kept::Bytes(Vec::new(), 0),
                T::Uuid if any => Kept::Wides(Vec::new()),
                T::Bit if matches!(func, AggFunc::BitAnd | AggFunc::BitOr | AggFunc::BitXor) => {
                    Kept::Bytes(Vec::new(), 0)
                }
                _ => return None,
            },
            set: Vec::new(),
        })
    }

    pub(super) fn resize(&mut self, groups: usize) {
        self.set.resize(groups, false);
        match &mut self.vals {
            Kept::Ints(v) => v.resize(groups, 0),
            Kept::Floats(v) => v.resize(groups, 0.0),
            Kept::Nums(v) => v.resize(groups, Numeric::from_i64(0)),
            Kept::Wides(v) => v.resize(groups, 0),
            Kept::Intervals(v) => v.resize(groups, Interval::default()),
            Kept::Bytes(v, _) => v.resize_with(groups, Vec::new),
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.set.capacity()
            + match &self.vals {
                Kept::Ints(v) => v.capacity() * 8,
                Kept::Floats(v) => v.capacity() * 8,
                Kept::Nums(v) => v.capacity() * size_of::<Numeric>(),
                Kept::Wides(v) => v.capacity() * 16,
                Kept::Intervals(v) => v.capacity() * 16,
                Kept::Bytes(v, heap) => v.capacity() * 24 + heap,
            }
    }

    /// Shows each group the values of `c` on `rows`, none of them null.
    pub(super) fn update(
        &mut self,
        c: &Column,
        rows: impl Iterator<Item = usize>,
        gid: &[u32],
    ) -> Result<()> {
        // A tie keeps the newer: `int4larger` and the rest return their
        // second argument unless the first wins.
        match self.func {
            AggFunc::Max => self.fold(c, rows, gid, Ordering::is_ge),
            AggFunc::Min => self.fold(c, rows, gid, Ordering::is_le),
            AggFunc::Sum => self.add(c, rows, gid),
            AggFunc::BitAnd => self.combine(c, rows, gid, "AND", |a, b| a & b),
            AggFunc::BitOr => self.combine(c, rows, gid, "OR", |a, b| a | b),
            AggFunc::BitXor => self.combine(c, rows, gid, "XOR", |a, b| a ^ b),
            _ => self.fold(c, rows, gid, |_| false),
        }
    }

    /// [`Pick::update`] for the sum of `money`, which is refused as soon as it is too much.
    fn add(&mut self, c: &Column, rows: impl Iterator<Item = usize>, gid: &[u32]) -> Result<()> {
        let (Kept::Ints(sums), Values::I64(v)) = (&mut self.vals, &c.values) else {
            return Err(mismatch(c));
        };
        for r in rows {
            let g = gid[r] as usize;
            sums[g] = sums[g].checked_add(v[r]).ok_or_else(out_of_range)?;
            self.set[g] = true;
        }
        Ok(())
    }

    /// [`Pick::update`] for bit strings of one length, which are combined into
    /// the one kept.
    fn combine(
        &mut self,
        c: &Column,
        rows: impl Iterator<Item = usize>,
        gid: &[u32],
        name: &str,
        f: impl Fn(u8, u8) -> u8,
    ) -> Result<()> {
        let Kept::Bytes(kept, heap) = &mut self.vals else {
            return Err(mismatch(c));
        };
        for r in rows {
            let g = gid[r] as usize;
            let (x, kept) = (c.values.bytes(r), &mut kept[g]);
            if !self.set[g] {
                let before = kept.capacity();
                // What a frame before had.
                kept.clear();
                kept.extend_from_slice(x);
                *heap += kept.capacity() - before;
                self.set[g] = true;
                continue;
            }
            same_size(Bits::of(kept), Bits::of(x), name)?;
            // All but the byte that says how many bits there are, which is the same.
            let bits = x.len() - 1;
            for (a, b) in kept[..bits].iter_mut().zip(x) {
                *a = f(*a, *b);
            }
        }
        Ok(())
    }

    /// [`Pick::update`], where a value replaces the one kept if `replaces`
    /// says so of how it compares with it; a loop for each.
    fn fold(
        &mut self,
        c: &Column,
        rows: impl Iterator<Item = usize>,
        gid: &[u32],
        replaces: impl Fn(Ordering) -> bool,
    ) -> Result<()> {
        let set = &mut self.set;
        macro_rules! pick {
            ($v:expr, $get:expr, $cmp:expr) => {
                for r in rows {
                    let g = gid[r] as usize;
                    let x = $get(r);
                    if !set[g] || replaces($cmp(&x, &$v[g])) {
                        $v[g] = x;
                        set[g] = true;
                    }
                }
            };
        }
        let floats = |a: &f64, b: &f64| float8_cmp(*a, *b);
        match (&mut self.vals, &c.values) {
            (Kept::Ints(o), Values::I16(v)) => pick!(o, |r| i64::from(v[r]), i64::cmp),
            (Kept::Ints(o), Values::I32(v)) => pick!(o, |r| i64::from(v[r]), i64::cmp),
            (Kept::Ints(o), Values::I64(v)) => pick!(o, |r| v[r], i64::cmp),
            (Kept::Ints(o), Values::Bool(v)) => pick!(o, |r| i64::from(v[r]), i64::cmp),
            (Kept::Floats(o), Values::F64(v)) => pick!(o, |r| v[r], floats),
            (Kept::Floats(o), Values::F32(v)) => pick!(o, |r| f64::from(v[r]), floats),
            (Kept::Nums(o), Values::Numeric(v)) => {
                pick!(o, |r| v[r], |a: &Numeric, b: &Numeric| numeric::cmp(*a, *b))
            }
            (Kept::Wides(o), Values::U128(v)) => pick!(o, |r| v[r], u128::cmp),
            (Kept::Intervals(o), Values::Interval(v)) => {
                pick!(o, |r| v[r], |a: &Interval, b: &Interval| a
                    .span()
                    .cmp(&b.span()))
            }
            (Kept::Bytes(o, heap), Values::Bytes { .. }) => {
                let compare = byte_order(c.ty.kind);
                let ordered = c.ty.kind.is_comparable() || self.func == AggFunc::AnyValue;
                for r in rows {
                    let g = gid[r] as usize;
                    let x = c.values.bytes(r);
                    if set[g] && !ordered {
                        c.ty.kind.need("a comparison function")?;
                    }
                    if !set[g] || replaces(compare(x, &o[g])) {
                        let before = o[g].capacity();
                        o[g].clear();
                        o[g].extend_from_slice(x);
                        *heap += o[g].capacity() - before;
                        set[g] = true;
                    }
                }
            }
            _ => return Err(mismatch(c)),
        }
        Ok(())
    }

    /// The values of groups `from..to`; `flag` is told which there are.
    pub(super) fn finish(
        &self,
        from: usize,
        to: usize,
        ty: SqlType,
        flag: &mut dyn FnMut(bool),
    ) -> Result<Values> {
        self.set[from..to].iter().for_each(|s| flag(*s));
        Ok(match &self.vals {
            Kept::Ints(v) => integers(v[from..to].iter().copied(), ty),
            Kept::Floats(v) if ty.kind == TypeKind::Float4 => {
                Values::F32(v[from..to].iter().map(|&x| x as f32).collect())
            }
            Kept::Floats(v) => Values::F64(v[from..to].to_vec()),
            Kept::Nums(v) => Values::Numeric(v[from..to].to_vec()),
            Kept::Wides(v) => Values::U128(v[from..to].to_vec()),
            Kept::Intervals(v) => Values::Interval(v[from..to].to_vec()),
            Kept::Bytes(v, _) => {
                let mut offsets = Vec::with_capacity(to - from + 1);
                offsets.push(0);
                let mut data = Vec::with_capacity(v[from..to].iter().map(Vec::len).sum());
                for b in &v[from..to] {
                    data.extend_from_slice(b);
                    offsets.push(crate::batch::offset(data.len())?);
                }
                Values::Bytes { offsets, data }
            }
        })
    }
}

/// Postgres's order of two values in a byte column of a kind.
pub(super) fn byte_order(kind: TypeKind) -> fn(&[u8], &[u8]) -> Ordering {
    match kind {
        TypeKind::Bpchar => |a, b| bpchar_trim(a).cmp(bpchar_trim(b)),
        TypeKind::Array(_) => array::compare,
        _ => |a, b| a.cmp(b),
    }
}

/// Values that were widened to 64 bits, as a column of `ty` holds them.
pub(super) fn integers(v: impl Iterator<Item = i64>, ty: SqlType) -> Values {
    match ty.kind {
        TypeKind::Bool => Values::Bool(v.map(|x| x as u8).collect()),
        TypeKind::Int2 => Values::I16(v.map(|x| x as i16).collect()),
        TypeKind::Int4 | TypeKind::Date => Values::I32(v.map(|x| x as i32).collect()),
        _ => Values::I64(v.collect()),
    }
}
