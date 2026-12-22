//! Arrow-shaped columns and batches (OQ-53).
//!
//! A column holds `len` physical rows: fixed-width values in one buffer,
//! variable-length values as `len + 1` `u32` offsets into one byte buffer,
//! and an optional validity bitmap (bit set = valid; none = all valid).
//! `boolean` is one byte per value, 0 or 1. A batch adds a selection: the
//! physical rows that are live, ascending; without one, every row is.

use std::sync::Arc;

use crate::error::{ExecError, Result, SqlState};
use crate::memory::Reservation;
use crate::types::{Datum, Interval, Numeric, SqlType, TimeTz, TypeKind, bpchar_trim};

pub use crate::bitmap::Bitmap;
pub use crate::rows::{Batch, Sel};

/// Rows per batch the operators aim for.
pub const BATCH_ROWS: usize = 2048;

/// Runs `$fixed` with `$x` bound to the vector of whichever fixed-width
/// variant `$v` is, or `$bytes` with a byte column's two buffers.
macro_rules! each_values {
    ($v:expr, $x:ident => $fixed:expr, ($o:ident, $d:ident) => $bytes:expr) => {
        match $v {
            Values::Bool($x) => $fixed,
            Values::I16($x) => $fixed,
            Values::I32($x) => $fixed,
            Values::I64($x) => $fixed,
            Values::F32($x) => $fixed,
            Values::F64($x) => $fixed,
            Values::U128($x) => $fixed,
            Values::Interval($x) => $fixed,
            Values::Numeric($x) => $fixed,
            Values::Bytes {
                offsets: $o,
                data: $d,
            } => $bytes,
        }
    };
}

/// The bytes one element of the vector takes.
fn width<T>(_: &[T]) -> usize {
    std::mem::size_of::<T>()
}

/// A column's values, by physical representation.
#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    /// `boolean`, 0 or 1 per row.
    Bool(Vec<u8>),
    /// `smallint`.
    I16(Vec<i16>),
    /// `integer` and `date` (days since 2000-01-01).
    I32(Vec<i32>),
    /// `bigint`, `time` (microseconds since midnight), `timestamp` and
    /// `timestamptz` (microseconds since 2000-01-01) and `oid`
    /// (widened, so that it compares unsigned).
    I64(Vec<i64>),
    /// `real`.
    F32(Vec<f32>),
    /// `double precision`.
    F64(Vec<f64>),
    /// `uuid`, its bytes as a big-endian number, which orders as they do;
    /// `timetz` as [`TimeTz::key`].
    U128(Vec<u128>),
    /// `interval`.
    Interval(Vec<Interval>),
    /// `numeric`.
    Numeric(Vec<Numeric>),
    /// Strings and `bytea`: `len + 1` offsets into `data`.
    Bytes {
        /// Start of row `i` is `offsets[i]`, end `offsets[i + 1]`.
        offsets: Vec<u32>,
        /// The bytes, UTF-8 for strings.
        data: Vec<u8>,
    },
}

impl Values {
    /// Empty values for a type, with room for `cap` rows.
    pub fn with_capacity(ty: SqlType, cap: usize) -> Result<Values> {
        Ok(match ty.kind {
            TypeKind::Bool => Values::Bool(Vec::with_capacity(cap)),
            TypeKind::Int2 => Values::I16(Vec::with_capacity(cap)),
            TypeKind::Int4 | TypeKind::Date => Values::I32(Vec::with_capacity(cap)),
            TypeKind::Int8
            | TypeKind::Time
            | TypeKind::Timestamp
            | TypeKind::TimestampTz
            | TypeKind::Oid => Values::I64(Vec::with_capacity(cap)),
            TypeKind::Float4 => Values::F32(Vec::with_capacity(cap)),
            TypeKind::Uuid | TypeKind::TimeTz => Values::U128(Vec::with_capacity(cap)),
            TypeKind::Interval => Values::Interval(Vec::with_capacity(cap)),
            TypeKind::Float8 => Values::F64(Vec::with_capacity(cap)),
            TypeKind::Numeric => Values::Numeric(Vec::with_capacity(cap)),
            TypeKind::Text
            | TypeKind::Varchar
            | TypeKind::Void
            | TypeKind::Bpchar
            | TypeKind::Bytea => {
                let mut offsets = Vec::with_capacity(cap + 1);
                offsets.push(0);
                Values::Bytes {
                    offsets,
                    data: Vec::new(),
                }
            }
            _ => return Err(ExecError::unsupported(format!("type {ty}"))),
        })
    }

    /// The number of rows.
    pub fn len(&self) -> usize {
        each_values!(self, v => v.len(), (offsets, _d) => offsets.len() - 1)
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Row `i` of a byte column.
    #[inline]
    pub fn bytes(&self, i: usize) -> &[u8] {
        match self {
            Values::Bytes { offsets, data } => &data[offsets[i] as usize..offsets[i + 1] as usize],
            _ => panic!("not a byte column"),
        }
    }

    /// Empties it, keeping the allocations.
    pub fn clear(&mut self) {
        each_values!(self, v => v.clear(), (offsets, data) => {
            offsets.truncate(1);
            data.clear();
        });
    }
}

/// The part of a query's memory budget that a large computed column holds
/// for as long as one of its copies lives. It takes no part in equality.
#[derive(Clone, Debug)]
pub struct Charge {
    _held: Arc<Reservation>,
}

impl Charge {
    /// A column's hold on `held`.
    pub(crate) fn new(held: Reservation) -> Charge {
        Charge {
            _held: Arc::new(held),
        }
    }
}

impl PartialEq for Charge {
    fn eq(&self, _: &Charge) -> bool {
        true
    }
}

/// A typed column.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Its type.
    pub ty: SqlType,
    /// Its values; a null row holds an arbitrary value.
    pub values: Values,
    /// Which rows are valid, or `None` when all are.
    pub validity: Option<Bitmap>,
    /// What it holds of the query's budget, if it is large and computed.
    pub charge: Option<Charge>,
}

impl Column {
    /// An empty column with room for `cap` rows.
    pub fn with_capacity(ty: SqlType, cap: usize) -> Result<Column> {
        Ok(Column {
            ty,
            values: Values::with_capacity(ty, cap)?,
            validity: None,
            charge: None,
        })
    }

    /// The number of rows.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Whether row `i` is valid (not null).
    #[inline]
    pub fn is_valid(&self, i: usize) -> bool {
        self.validity.as_ref().is_none_or(|v| v.get(i))
    }

    /// Row `i` of a byte column as comparisons, hashes and sorts see it:
    /// a `char(n)` without its trailing blanks.
    #[inline]
    pub fn key_bytes(&self, i: usize) -> &[u8] {
        let b = self.values.bytes(i);
        if self.ty.kind == TypeKind::Bpchar {
            bpchar_trim(b)
        } else {
            b
        }
    }

    /// Row `i` as a value.
    pub fn datum(&self, i: usize) -> Datum {
        if !self.is_valid(i) {
            return Datum::Null;
        }
        match (&self.values, self.ty.kind) {
            (Values::Bool(v), _) => Datum::Bool(v[i] != 0),
            (Values::I16(v), _) => Datum::Int2(v[i]),
            (Values::I32(v), TypeKind::Date) => Datum::Date(v[i]),
            (Values::I32(v), _) => Datum::Int4(v[i]),
            (Values::I64(v), TypeKind::Timestamp) => Datum::Timestamp(v[i]),
            (Values::I64(v), TypeKind::TimestampTz) => Datum::TimestampTz(v[i]),
            (Values::I64(v), TypeKind::Time) => Datum::Time(v[i]),
            (Values::I64(v), TypeKind::Oid) => Datum::Oid(v[i] as u32),
            (Values::I64(v), _) => Datum::Int8(v[i]),
            (Values::F32(v), _) => Datum::Float4(v[i]),
            (Values::F64(v), _) => Datum::Float8(v[i]),
            (Values::Numeric(v), _) => Datum::Numeric(v[i]),
            (Values::Interval(v), _) => Datum::Interval(v[i]),
            (Values::U128(v), TypeKind::TimeTz) => Datum::TimeTz(TimeTz::from_key(v[i])),
            (Values::U128(v), _) => Datum::Uuid(v[i].to_be_bytes()),
            (Values::Bytes { .. }, TypeKind::Bytea) => Datum::Bytea(self.values.bytes(i).into()),
            (Values::Bytes { .. }, TypeKind::Bpchar) => {
                Datum::Bpchar(String::from_utf8_lossy(self.values.bytes(i)).into())
            }
            (Values::Bytes { .. }, _) => {
                Datum::Text(String::from_utf8_lossy(self.values.bytes(i)).into())
            }
        }
    }

    /// Appends a value, which must fit the column's type.
    pub fn push(&mut self, d: &Datum) -> Result<()> {
        let n = self.len();
        let valid = !d.is_null();
        match (&mut self.values, d) {
            (Values::Bool(v), Datum::Bool(b)) => v.push(u8::from(*b)),
            (Values::I16(v), Datum::Int2(x)) => v.push(*x),
            (Values::I32(v), Datum::Int4(x) | Datum::Date(x)) => v.push(*x),
            (
                Values::I64(v),
                Datum::Int8(x) | Datum::Time(x) | Datum::Timestamp(x) | Datum::TimestampTz(x),
            ) => v.push(*x),
            (Values::I64(v), Datum::Oid(x)) => v.push(i64::from(*x)),
            (Values::F32(v), Datum::Float4(x)) => v.push(*x),
            (Values::F64(v), Datum::Float8(x)) => v.push(*x),
            (Values::U128(v), Datum::Uuid(x)) => v.push(u128::from_be_bytes(*x)),
            (Values::U128(v), Datum::TimeTz(x)) => v.push(x.key()),
            (Values::Interval(v), Datum::Interval(x)) => v.push(*x),
            (Values::Numeric(v), Datum::Numeric(x)) => v.push(*x),
            (Values::Bytes { offsets, data }, Datum::Text(s) | Datum::Bpchar(s)) => {
                data.extend_from_slice(s.as_bytes());
                offsets.push(offset(data.len())?);
            }
            (Values::Bytes { offsets, data }, Datum::Bytea(b)) => {
                data.extend_from_slice(b);
                offsets.push(offset(data.len())?);
            }
            (values, Datum::Null) => push_default(values)?,
            (_, d) => {
                return Err(ExecError::new(
                    SqlState::DatatypeMismatch,
                    format!("{d:?} does not fit a column of type {}", self.ty),
                ));
            }
        }
        if !valid || self.validity.is_some() {
            let bits = self.validity.get_or_insert_with(|| Bitmap::all_set(n));
            bits.push(valid);
        }
        Ok(())
    }

    /// A column of these values.
    pub fn from_datums(ty: SqlType, datums: &[Datum]) -> Result<Column> {
        let mut c = Column::with_capacity(ty, datums.len())?;
        for d in datums {
            c.push(d)?;
        }
        Ok(c)
    }

    /// Heap bytes the column holds (capacity, not length), for budgets.
    pub fn heap_bytes(&self) -> usize {
        let v = each_values!(
            &self.values,
            v => v.capacity() * width(v),
            (offsets, data) => offsets.capacity() * 4 + data.capacity()
        );
        v + self.validity.as_ref().map_or(0, Bitmap::heap_bytes)
    }

    /// Grows the buffers so that `extend_from(src, sel)` allocates
    /// nothing, at least doubling a buffer that grows. `before` is told
    /// the bytes first and may refuse, so a budget is charged before the
    /// memory is taken.
    pub fn reserve_for(
        &mut self,
        src: &Column,
        sel: Sel<'_>,
        before: impl FnOnce(usize) -> Result<()>,
    ) -> Result<()> {
        fn plan(len: usize, cap: usize, add: usize) -> usize {
            if len + add <= cap {
                0
            } else {
                (len + add).max(2 * cap) - len
            }
        }
        let rows = sel.len();
        let (len, cap, width) = each_values!(
            &self.values,
            v => (v.len(), v.capacity(), width(v)),
            (offsets, _d) => (offsets.len(), offsets.capacity(), 4)
        );
        let more = plan(len, cap, rows);
        let (mut data_more, mut data_bytes) = (0, 0);
        if let Values::Bytes { data, .. } = &self.values {
            let mut add = 0;
            sel.for_each(|i| add += src.values.bytes(i).len());
            data_more = plan(data.len(), data.capacity(), add);
            data_bytes = data_more.saturating_sub(data.capacity() - data.len());
        }
        // A bitmap once either side has one, as `extend_from` makes it.
        let has_bits = self.validity.is_some() || src.validity.is_some();
        let rows_now = self.len();
        let bits = Bitmap::room_bytes(self.validity.as_ref(), rows_now, rows);
        let bits = if has_bits { bits } else { 0 };
        before(more.saturating_sub(cap - len) * width + data_bytes + bits)?;
        // Exact: `plan` already doubles; `reserve` rounds small vectors up.
        each_values!(&mut self.values, v => v.reserve_exact(more), (offsets, data) => {
            offsets.reserve_exact(more);
            data.reserve_exact(data_more);
        });
        if has_bits {
            Bitmap::make_room(&mut self.validity, rows_now, rows);
        }
        Ok(())
    }

    /// The bytes `gather(sel)` allocates.
    pub fn gather_bytes(&self, sel: &[u32]) -> usize {
        let rows = sel.len();
        let v = each_values!(
            &self.values,
            v => rows * width(v),
            (_o, _d) => {
                (rows + 1) * 4
                    + sel
                        .iter()
                        .map(|&i| self.values.bytes(i as usize).len())
                        .sum::<usize>()
            }
        );
        v + self.validity.as_ref().map_or(0, |_| rows.div_ceil(64) * 8)
    }

    /// Appends `src`'s rows at `sel`, in order; `src` has this type.
    pub fn extend_from(&mut self, src: &Column, sel: Sel<'_>) -> Result<()> {
        let start = self.len();
        macro_rules! fixed {
            ($out:expr, $v:expr) => {{
                match sel {
                    Sel::All(n) => $out.extend_from_slice(&$v[..n]),
                    Sel::Some(s) => $out.extend(s.iter().map(|&i| $v[i as usize])),
                }
            }};
        }
        match (&mut self.values, &src.values) {
            (Values::Bool(o), Values::Bool(v)) => fixed!(o, v),
            (Values::I16(o), Values::I16(v)) => fixed!(o, v),
            (Values::I32(o), Values::I32(v)) => fixed!(o, v),
            (Values::I64(o), Values::I64(v)) => fixed!(o, v),
            (Values::F32(o), Values::F32(v)) => fixed!(o, v),
            (Values::F64(o), Values::F64(v)) => fixed!(o, v),
            (Values::U128(o), Values::U128(v)) => fixed!(o, v),
            (Values::Interval(o), Values::Interval(v)) => fixed!(o, v),
            (Values::Numeric(o), Values::Numeric(v)) => fixed!(o, v),
            (Values::Bytes { offsets, data }, Values::Bytes { .. }) => {
                let mut r = Ok(());
                sel.for_each(|i| {
                    data.extend_from_slice(src.values.bytes(i));
                    if r.is_ok() {
                        r = offset(data.len()).map(|o| offsets.push(o));
                    }
                });
                r?;
            }
            _ => {
                return Err(ExecError::new(
                    SqlState::DatatypeMismatch,
                    format!("a {} column appended to a {} one", src.ty, self.ty),
                ));
            }
        }
        if self.validity.is_some() || src.validity.is_some() {
            let bits = self.validity.get_or_insert_with(|| Bitmap::all_set(start));
            sel.for_each(|i| bits.push(src.is_valid(i)));
        }
        Ok(())
    }

    /// The rows at `sel`, in order, as a new column.
    pub fn gather(&self, sel: &[u32]) -> Column {
        let values = match &self.values {
            Values::Bool(v) => Values::Bool(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::I16(v) => Values::I16(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::I32(v) => Values::I32(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::I64(v) => Values::I64(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::F32(v) => Values::F32(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::F64(v) => Values::F64(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::U128(v) => Values::U128(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::Interval(v) => Values::Interval(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::Numeric(v) => Values::Numeric(sel.iter().map(|&i| v[i as usize]).collect()),
            Values::Bytes { .. } => {
                let mut offsets = Vec::with_capacity(sel.len() + 1);
                offsets.push(0u32);
                let total = sel
                    .iter()
                    .map(|&i| self.values.bytes(i as usize).len())
                    .sum();
                let mut data = Vec::with_capacity(total);
                for &i in sel {
                    data.extend_from_slice(self.values.bytes(i as usize));
                    offsets.push(data.len() as u32);
                }
                Values::Bytes { offsets, data }
            }
        };
        let validity = self.validity.as_ref().and_then(|v| {
            let mut out = Bitmap::all_clear(sel.len());
            for (j, &i) in sel.iter().enumerate() {
                out.set(j, v.get(i as usize));
            }
            (!out.all()).then_some(out)
        });
        Column {
            ty: self.ty,
            values,
            validity,
            charge: None,
        }
    }
}

/// An offset into a byte column's data, which stays under 4 GiB.
pub(crate) fn offset(len: usize) -> Result<u32> {
    u32::try_from(len)
        .map_err(|_| ExecError::new(SqlState::OutOfMemory, "a batch's string data passed 4 GiB"))
}

/// Appends an arbitrary value for a null row.
pub(crate) fn push_default(values: &mut Values) -> Result<()> {
    each_values!(values, v => v.push(Default::default()), (offsets, data) => {
        offsets.push(offset(data.len())?)
    });
    Ok(())
}
