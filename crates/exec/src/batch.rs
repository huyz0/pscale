//! Arrow-shaped columns and batches (OQ-53).
//!
//! A column holds `len` physical rows: fixed-width values in one buffer,
//! variable-length values as `len + 1` `u32` offsets into one byte buffer,
//! and an optional validity bitmap (bit set = valid; none = all valid).
//! `boolean` is one byte per value, 0 or 1. A batch adds a selection: the
//! physical rows that are live, ascending; without one, every row is.

use crate::error::{ExecError, Result, SqlState};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

pub use crate::bitmap::Bitmap;

/// Rows per batch the operators aim for.
pub const BATCH_ROWS: usize = 2048;

/// A column's values, by physical representation.
#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    /// `boolean`, 0 or 1 per row.
    Bool(Vec<u8>),
    /// `smallint`.
    I16(Vec<i16>),
    /// `integer` and `date` (days since 2000-01-01).
    I32(Vec<i32>),
    /// `bigint` and `timestamp` (microseconds since 2000-01-01).
    I64(Vec<i64>),
    /// `double precision`.
    F64(Vec<f64>),
    /// `numeric`.
    Numeric(Vec<Numeric>),
    /// Strings: `len + 1` offsets into `data`.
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
            TypeKind::Int8 | TypeKind::Timestamp => Values::I64(Vec::with_capacity(cap)),
            TypeKind::Float8 => Values::F64(Vec::with_capacity(cap)),
            TypeKind::Numeric => Values::Numeric(Vec::with_capacity(cap)),
            TypeKind::Text | TypeKind::Varchar => {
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
        match self {
            Values::Bool(v) => v.len(),
            Values::I16(v) => v.len(),
            Values::I32(v) => v.len(),
            Values::I64(v) => v.len(),
            Values::F64(v) => v.len(),
            Values::Numeric(v) => v.len(),
            Values::Bytes { offsets, .. } => offsets.len() - 1,
        }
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
        match self {
            Values::Bool(v) => v.clear(),
            Values::I16(v) => v.clear(),
            Values::I32(v) => v.clear(),
            Values::I64(v) => v.clear(),
            Values::F64(v) => v.clear(),
            Values::Numeric(v) => v.clear(),
            Values::Bytes { offsets, data } => {
                offsets.truncate(1);
                data.clear();
            }
        }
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
}

impl Column {
    /// An empty column with room for `cap` rows.
    pub fn with_capacity(ty: SqlType, cap: usize) -> Result<Column> {
        Ok(Column {
            ty,
            values: Values::with_capacity(ty, cap)?,
            validity: None,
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
            (Values::I64(v), _) => Datum::Int8(v[i]),
            (Values::F64(v), _) => Datum::Float8(v[i]),
            (Values::Numeric(v), _) => Datum::Numeric(v[i]),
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
            (Values::I64(v), Datum::Int8(x) | Datum::Timestamp(x)) => v.push(*x),
            (Values::F64(v), Datum::Float8(x)) => v.push(*x),
            (Values::Numeric(v), Datum::Numeric(x)) => v.push(*x),
            (Values::Bytes { offsets, data }, Datum::Text(s)) => {
                data.extend_from_slice(s.as_bytes());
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
        let v = match &self.values {
            Values::Bool(v) => v.capacity(),
            Values::I16(v) => v.capacity() * 2,
            Values::I32(v) => v.capacity() * 4,
            Values::I64(v) => v.capacity() * 8,
            Values::F64(v) => v.capacity() * 8,
            Values::Numeric(v) => v.capacity() * std::mem::size_of::<Numeric>(),
            Values::Bytes { offsets, data } => offsets.capacity() * 4 + data.capacity(),
        };
        v + self
            .validity
            .as_ref()
            .map_or(0, |b| b.len().div_ceil(64) * 8)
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
        let (len, cap, width) = match &self.values {
            Values::Bool(v) => (v.len(), v.capacity(), 1),
            Values::I16(v) => (v.len(), v.capacity(), 2),
            Values::I32(v) => (v.len(), v.capacity(), 4),
            Values::I64(v) => (v.len(), v.capacity(), 8),
            Values::F64(v) => (v.len(), v.capacity(), 8),
            Values::Numeric(v) => (v.len(), v.capacity(), std::mem::size_of::<Numeric>()),
            Values::Bytes { offsets, .. } => (offsets.len(), offsets.capacity(), 4),
        };
        let more = plan(len, cap, rows);
        let (mut data_more, mut data_bytes) = (0, 0);
        if let Values::Bytes { data, .. } = &self.values {
            let mut add = 0;
            sel.for_each(|i| add += src.values.bytes(i).len());
            data_more = plan(data.len(), data.capacity(), add);
            data_bytes = data_more.saturating_sub(data.capacity() - data.len());
        }
        // A bitmap word per 64 rows, doubled as a vector grows.
        let bits = if self.validity.is_none() && src.validity.is_some() {
            // The first null: a bitmap over every row kept so far.
            2 * (len + rows).div_ceil(64) * 8 + 8
        } else if self.validity.is_some() || src.validity.is_some() {
            2 * (rows.div_ceil(64) + 1) * 8
        } else {
            0
        };
        before(more.saturating_sub(cap - len) * width + data_bytes + bits)?;
        // Exact: `plan` already doubles; `reserve` rounds small vectors up.
        match &mut self.values {
            Values::Bool(v) => v.reserve_exact(more),
            Values::I16(v) => v.reserve_exact(more),
            Values::I32(v) => v.reserve_exact(more),
            Values::I64(v) => v.reserve_exact(more),
            Values::F64(v) => v.reserve_exact(more),
            Values::Numeric(v) => v.reserve_exact(more),
            Values::Bytes { offsets, data } => {
                offsets.reserve_exact(more);
                data.reserve_exact(data_more);
            }
        }
        Ok(())
    }

    /// The bytes `gather(sel)` allocates.
    pub fn gather_bytes(&self, sel: &[u32]) -> usize {
        let rows = sel.len();
        let v = match &self.values {
            Values::Bool(_) => rows,
            Values::I16(_) => rows * 2,
            Values::I32(_) => rows * 4,
            Values::I64(_) | Values::F64(_) => rows * 8,
            Values::Numeric(_) => rows * std::mem::size_of::<Numeric>(),
            Values::Bytes { .. } => {
                (rows + 1) * 4
                    + sel
                        .iter()
                        .map(|&i| self.values.bytes(i as usize).len())
                        .sum::<usize>()
            }
        };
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
            (Values::F64(o), Values::F64(v)) => fixed!(o, v),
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
            Values::F64(v) => Values::F64(sel.iter().map(|&i| v[i as usize]).collect()),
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
        }
    }
}

/// An offset into a byte column's data, which stays under 4 GiB.
pub(crate) fn offset(len: usize) -> Result<u32> {
    u32::try_from(len)
        .map_err(|_| ExecError::new(SqlState::OutOfMemory, "a batch's string data passed 4 GiB"))
}

fn push_default(values: &mut Values) -> Result<()> {
    match values {
        Values::Bool(v) => v.push(0),
        Values::I16(v) => v.push(0),
        Values::I32(v) => v.push(0),
        Values::I64(v) => v.push(0),
        Values::F64(v) => v.push(0.0),
        Values::Numeric(v) => v.push(Numeric::from_i64(0)),
        Values::Bytes { offsets, data } => offsets.push(offset(data.len())?),
    }
    Ok(())
}

/// Columns of equal length, and the live rows among them.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    /// The columns.
    pub columns: Vec<Column>,
    /// Physical rows in every column.
    pub len: usize,
    /// Live rows, ascending; `None` means all `len`.
    pub sel: Option<Vec<u32>>,
}

impl Batch {
    /// A batch with no columns and no rows, for an operator to fill.
    pub fn empty() -> Batch {
        Batch {
            columns: Vec::new(),
            len: 0,
            sel: None,
        }
    }

    /// A batch with every row live.
    pub fn new(columns: Vec<Column>, len: usize) -> Batch {
        debug_assert!(columns.iter().all(|c| c.len() == len));
        Batch {
            columns,
            len,
            sel: None,
        }
    }

    /// The number of live rows.
    pub fn rows(&self) -> usize {
        self.sel.as_ref().map_or(self.len, Vec::len)
    }

    /// The live rows' physical indexes.
    pub fn live(&self) -> Sel<'_> {
        match &self.sel {
            Some(s) => Sel::Some(s),
            None => Sel::All(self.len),
        }
    }

    /// The live rows only, as a batch without a selection.
    pub fn compact(&self) -> Batch {
        match &self.sel {
            None => self.clone(),
            Some(s) => Batch::new(self.columns.iter().map(|c| c.gather(s)).collect(), s.len()),
        }
    }

    /// Live row `i` (counting live rows) as values.
    pub fn row(&self, i: usize) -> Vec<Datum> {
        let p = self.sel.as_ref().map_or(i, |s| s[i] as usize);
        self.columns.iter().map(|c| c.datum(p)).collect()
    }
}

/// A set of physical rows: all of the first `n`, or a list.
#[derive(Clone, Copy, Debug)]
pub enum Sel<'a> {
    /// Rows `0..n`.
    All(usize),
    /// These rows, ascending.
    Some(&'a [u32]),
}

impl Sel<'_> {
    /// The number of rows.
    pub fn len(&self) -> usize {
        match self {
            Sel::All(n) => *n,
            Sel::Some(s) => s.len(),
        }
    }

    /// Whether it holds no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `f` on each row index.
    #[inline]
    pub fn for_each(&self, mut f: impl FnMut(usize)) {
        match self {
            Sel::All(n) => (0..*n).for_each(f),
            Sel::Some(s) => s.iter().for_each(|&i| f(i as usize)),
        }
    }

    /// Whether `f` holds for any row.
    #[inline]
    pub fn any(&self, mut f: impl FnMut(usize) -> bool) -> bool {
        match self {
            Sel::All(n) => (0..*n).any(f),
            Sel::Some(s) => s.iter().any(|&i| f(i as usize)),
        }
    }
}
