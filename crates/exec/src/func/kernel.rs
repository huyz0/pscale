//! How a function over values becomes a batch kernel and a call on one
//! row: typed readers of argument columns, loops over the selected rows
//! that skip nulls, and the text a row writes.

use std::borrow::Cow;

use crate::batch::{Column, Sel, Values, offset};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::eval::{Val, and_validity};
use crate::memory::MemoryBudget;
use crate::types::{self, Datum, Numeric, SqlType, TypeKind};

/// The longest value: Postgres's `MaxAllocSize` less its header.
pub(crate) const LONGEST: usize = 0x3FFF_FFFF - 4;

pub(crate) fn too_long() -> ExecError {
    ExecError::new(SqlState::ProgramLimitExceeded, "requested length too large")
}

/// A type an argument is read as.
pub(super) trait Arg {
    /// Its kind; `text` stands for `varchar` too.
    const KIND: TypeKind;
    /// A value of it.
    type Ref<'a>: Copy;
    /// A column's values.
    type Rows<'a>: Copy;
    /// The values of a column of this kind.
    fn rows(c: &Column) -> Self::Rows<'_>;
    /// Row `i`. (The bound lets each implementation spell `Rows<'a>` out.)
    fn at<'a: 'a>(rows: Self::Rows<'a>, i: usize) -> Self::Ref<'a>;
    /// A value of this kind.
    fn of(d: &Datum) -> Self::Ref<'_>;
}

/// A type of fixed width a function returns.
pub(super) trait Ret: Arg {
    /// Its value in a column.
    type Item: Clone + Default;
    /// The column's values.
    fn values(v: Vec<Self::Item>) -> Values;
    /// One value.
    fn datum(v: Self::Item) -> Datum;
}

macro_rules! fixed_kind {
    ($name:ident, $item:ty, $column:ident, $kind:ident) => {
        #[doc = concat!("`", stringify!($name), "` arguments and results.")]
        pub(super) struct $name;

        impl Arg for $name {
            const KIND: TypeKind = TypeKind::$kind;
            type Ref<'a> = $item;
            type Rows<'a> = &'a [$item];
            fn rows(c: &Column) -> &[$item] {
                match &c.values {
                    Values::$column(v) => v,
                    _ => unreachable!("{} is not stored so", c.ty),
                }
            }
            #[inline]
            fn at<'a: 'a>(rows: &'a [$item], i: usize) -> $item {
                rows[i]
            }
            #[inline]
            fn of(d: &Datum) -> $item {
                match d {
                    Datum::$kind(v) => *v,
                    _ => unreachable!("{d:?} is of another type"),
                }
            }
        }

        impl Ret for $name {
            type Item = $item;
            fn values(v: Vec<$item>) -> Values {
                Values::$column(v)
            }
            fn datum(v: $item) -> Datum {
                Datum::$kind(v)
            }
        }
    };
}

fixed_kind!(Int2, i16, I16, Int2);
fixed_kind!(Int4, i32, I32, Int4);
fixed_kind!(Int8, i64, I64, Int8);
fixed_kind!(Float4, f32, F32, Float4);
fixed_kind!(Float8, f64, F64, Float8);
fixed_kind!(Num, Numeric, Numeric, Numeric);
fixed_kind!(Date, i32, I32, Date);
fixed_kind!(Time, i64, I64, Time);
fixed_kind!(Timestamp, i64, I64, Timestamp);
fixed_kind!(TimestampTz, i64, I64, TimestampTz);
fixed_kind!(Interval, crate::types::Interval, Interval, Interval);

/// `timetz` arguments and results, whose columns hold keys.
pub(super) struct TimeTz;

impl Arg for TimeTz {
    const KIND: TypeKind = TypeKind::TimeTz;
    type Ref<'a> = types::TimeTz;
    type Rows<'a> = &'a [u128];
    fn rows(c: &Column) -> &[u128] {
        match &c.values {
            Values::U128(v) => v,
            _ => unreachable!("{} is not stored so", c.ty),
        }
    }
    #[inline]
    fn at<'a: 'a>(rows: &'a [u128], i: usize) -> types::TimeTz {
        types::TimeTz::from_key(rows[i])
    }
    #[inline]
    fn of(d: &Datum) -> types::TimeTz {
        match d {
            Datum::TimeTz(v) => *v,
            _ => unreachable!("{d:?} is of another type"),
        }
    }
}

impl Ret for TimeTz {
    type Item = u128;
    fn values(v: Vec<u128>) -> Values {
        Values::U128(v)
    }
    fn datum(v: u128) -> Datum {
        Datum::TimeTz(types::TimeTz::from_key(v))
    }
}

/// `boolean` results.
pub(super) struct Bool;

impl Arg for Bool {
    const KIND: TypeKind = TypeKind::Bool;
    type Ref<'a> = bool;
    type Rows<'a> = &'a [u8];
    fn rows(c: &Column) -> &[u8] {
        match &c.values {
            Values::Bool(v) => v,
            _ => unreachable!("{} is not stored so", c.ty),
        }
    }
    fn at<'a: 'a>(rows: &'a [u8], i: usize) -> bool {
        rows[i] != 0
    }
    fn of(d: &Datum) -> bool {
        *d == Datum::Bool(true)
    }
}

impl Ret for Bool {
    type Item = u8;
    fn values(v: Vec<u8>) -> Values {
        Values::Bool(v)
    }
    fn datum(v: u8) -> Datum {
        Datum::Bool(v != 0)
    }
}

/// The values of a column of strings.
#[derive(Clone, Copy)]
pub(super) struct Strings<'a> {
    offsets: &'a [u32],
    data: &'a [u8],
}

impl<'a> Strings<'a> {
    fn new(c: &'a Column) -> Strings<'a> {
        match &c.values {
            Values::Bytes { offsets, data } => Strings { offsets, data },
            _ => unreachable!("{} is not stored so", c.ty),
        }
    }

    #[inline]
    fn get(self, i: usize) -> &'a [u8] {
        &self.data[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
}

macro_rules! bytes_kind {
    ($name:ident) => {
        #[doc = concat!("`", stringify!($name), "` arguments, as their bytes.")]
        pub(super) struct $name;

        impl Arg for $name {
            const KIND: TypeKind = TypeKind::$name;
            type Ref<'a> = &'a [u8];
            type Rows<'a> = Strings<'a>;
            fn rows(c: &Column) -> Strings<'_> {
                Strings::new(c)
            }
            #[inline]
            fn at<'a: 'a>(rows: Strings<'a>, i: usize) -> &'a [u8] {
                rows.get(i)
            }
            #[inline]
            fn of(d: &Datum) -> &[u8] {
                d.bytes().unwrap_or_default()
            }
        }
    };
}

bytes_kind!(Text);
bytes_kind!(Bpchar);
bytes_kind!(Bytea);

/// One argument of a batch: a column, or a value for every row.
pub(super) enum Reader<'a, A: Arg> {
    Rows(A::Rows<'a>),
    Same(A::Ref<'a>),
}

impl<'a, A: Arg> Reader<'a, A> {
    pub(super) fn new(v: &'a Val<'_>) -> Reader<'a, A> {
        match v {
            Val::Col(c) => Reader::Rows(A::rows(c)),
            Val::Const(d, _) => Reader::Same(A::of(d)),
        }
    }

    #[inline]
    pub(super) fn get(&self, i: usize) -> A::Ref<'a> {
        match self {
            Reader::Rows(r) => A::at(*r, i),
            Reader::Same(v) => *v,
        }
    }
}

/// The rows on which no argument is null.
pub(super) fn validity(args: &[Val<'_>]) -> Option<Bitmap> {
    args.iter().fold(None, |v, a| match a {
        Val::Col(c) => and_validity(v.as_ref(), c.validity.as_ref()),
        Val::Const(..) => v,
    })
}

/// A kernel whose results have a fixed width.
pub(super) fn fixed<R: Ret>(
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    f: impl Fn(usize) -> Result<R::Item>,
) -> Result<Val<'static>> {
    let validity = validity(args);
    let mut out = vec![R::Item::default(); n];
    if let (Sel::All(_), None) = (sel, &validity) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = f(i)?;
        }
    } else {
        let mut res = Ok(());
        sel.for_each(|i| {
            if res.is_ok() && validity.as_ref().is_none_or(|v| v.get(i)) {
                match f(i) {
                    Ok(v) => out[i] = v,
                    Err(e) => res = Err(e),
                }
            }
        });
        res?;
    }
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::of(R::KIND),
        values: R::values(out),
        validity,
        charge: None,
    })))
}

/// [`fixed`] for a function that is null on some values: `None`.
pub(super) fn partial<R: Ret>(
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    f: impl Fn(usize) -> Result<Option<R::Item>>,
) -> Result<Val<'static>> {
    let given = validity(args);
    let all = given.is_none() && matches!(sel, Sel::All(_));
    let mut valid = given.unwrap_or_else(|| Bitmap::all_set(n));
    let mut out = vec![R::Item::default(); n];
    if all {
        for (i, o) in out.iter_mut().enumerate() {
            match f(i)? {
                Some(v) => *o = v,
                None => valid.set(i, false),
            }
        }
    } else {
        let mut res = Ok(());
        sel.for_each(|i| {
            if res.is_ok() && valid.get(i) {
                match f(i) {
                    Ok(Some(v)) => out[i] = v,
                    Ok(None) => valid.set(i, false),
                    Err(e) => res = Err(e),
                }
            }
        });
        res?;
    }
    Ok(Val::Col(Cow::Owned(Column {
        ty: SqlType::of(R::KIND),
        values: R::values(out),
        validity: Some(valid),
        charge: None,
    })))
}

/// Where a function writes its string: behind the rows before it.
pub(crate) struct Out<'a> {
    data: Vec<u8>,
    /// Where this row's value starts.
    from: usize,
    pub(super) room: Room<'a>,
    /// A value printed on its way into the string.
    pub(super) scratch: String,
}

impl<'a> Out<'a> {
    /// The rows written, as a column.
    pub(crate) fn column(
        self,
        ty: SqlType,
        offsets: Vec<u32>,
        validity: Option<Bitmap>,
    ) -> Val<'static> {
        Val::Col(Cow::Owned(Column {
            ty,
            values: Values::Bytes {
                offsets,
                data: self.data,
            },
            validity,
            charge: self.room.charge(),
        }))
    }

    pub(crate) fn new(budget: Option<&'a MemoryBudget>) -> Out<'a> {
        Out {
            data: Vec::new(),
            from: 0,
            room: Room::new(budget),
            scratch: String::new(),
        }
    }
}

impl Out<'_> {
    /// Makes room for `n` more bytes of this value, or refuses it:
    /// `54000` past a gigabyte, `53200` past the query's memory.
    pub(crate) fn reserve(&mut self, n: usize) -> Result<()> {
        if self.len().saturating_add(n) > LONGEST {
            return Err(too_long());
        }
        self.room.grow(self.data.len() + n)?;
        self.data.reserve(n);
        Ok(())
    }

    /// The buffer, with room for `n` more bytes.
    #[inline]
    pub(crate) fn spare(&mut self, n: usize) -> Result<&mut Vec<u8>> {
        if self.data.capacity() - self.data.len() < n {
            self.reserve(n)?;
        }
        Ok(&mut self.data)
    }

    /// Counts `bytes` that a function keeps beside its result.
    pub(crate) fn beside(&self, bytes: usize) -> Result<impl Sized + use<>> {
        self.room.beside(bytes)
    }

    /// Forgets what is written.
    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.from = 0;
    }

    /// This value's length so far.
    pub(crate) fn len(&self) -> usize {
        self.data.len() - self.from
    }

    /// Appends `b`, once there is room for it as [`Out::reserve`] says.
    #[inline]
    pub(crate) fn put(&mut self, b: &[u8]) -> Result<()> {
        self.spare(b.len())?.extend_from_slice(b);
        Ok(())
    }

    #[inline]
    pub(crate) fn byte(&mut self, b: u8) -> Result<()> {
        self.put(&[b])
    }

    pub(super) fn char(&mut self, c: char) -> Result<()> {
        self.put(c.encode_utf8(&mut [0; 4]).as_bytes())
    }

    /// This value's bytes so far.
    pub(crate) fn written(&mut self) -> &mut [u8] {
        &mut self.data[self.from..]
    }

    /// Where this value ends, with room in the budget for what is written.
    #[inline]
    fn end(&mut self) -> Result<u32> {
        if self.len() > LONGEST {
            return Err(too_long());
        }
        self.room.grow(self.data.len())?;
        offset(self.data.len())
    }

    /// Takes back all after the first `len` bytes of this value.
    pub(super) fn cut(&mut self, len: usize) {
        self.data.truncate(self.from + len);
    }

    /// For functions that append to a buffer they have reserved room in.
    pub(crate) fn buffer(&mut self) -> &mut Vec<u8> {
        &mut self.data
    }
}

/// A kernel whose results are strings or `bytea`, each row's appended to
/// the result column's bytes.
pub(super) fn bytes(
    ty: TypeKind,
    args: &[Val<'_>],
    n: usize,
    sel: Sel<'_>,
    budget: Option<&MemoryBudget>,
    f: impl Fn(usize, &mut Out<'_>) -> Result<()>,
) -> Result<Val<'static>> {
    let validity = validity(args);
    let (offsets, out) = write_rows(n, sel, budget, |i, out| {
        if validity.as_ref().is_none_or(|v| v.get(i)) {
            f(i, out)?;
        }
        Ok(())
    })?;
    Ok(out.column(SqlType::of(ty), offsets, validity))
}

/// Has `f` write the string of each selected row; the others are empty.
#[inline]
pub(crate) fn write_rows<'a>(
    n: usize,
    sel: Sel<'_>,
    budget: Option<&'a MemoryBudget>,
    mut f: impl FnMut(usize, &mut Out<'a>) -> Result<()>,
) -> Result<(Vec<u32>, Out<'a>)> {
    let mut offsets = vec![0u32; n + 1];
    let mut out = Out::new(budget);
    let (mut next, mut res) = (0, Ok(()));
    sel.for_each(|i| {
        if res.is_err() {
            return;
        }
        // Rows skipped since the last one are empty.
        offsets[next + 1..=i].fill(out.data.len() as u32);
        out.from = out.data.len();
        next = i + 1;
        res = f(i, &mut out)
            .and_then(|()| out.end())
            .map(|end| offsets[next] = end);
    });
    res?;
    offsets[next + 1..].fill(out.data.len() as u32);
    Ok((offsets, out))
}

/// One row of [`bytes`].
pub(super) fn one(
    ty: TypeKind,
    budget: Option<&MemoryBudget>,
    f: impl FnOnce(&mut Out<'_>) -> Result<()>,
) -> Result<Datum> {
    let mut out = Out::new(budget);
    f(&mut out)?;
    out.end()?;
    Ok(match ty {
        TypeKind::Bytea => Datum::Bytea(out.data.into()),
        // Every function writes whole characters.
        _ => Datum::Text(String::from_utf8_lossy(&out.data).into()),
    })
}
