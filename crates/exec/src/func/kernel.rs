//! How a function over values becomes a batch kernel and a call on one
//! row: typed readers of argument columns, loops over the selected rows
//! that skip nulls, and the text a row writes.

use std::borrow::Cow;

pub(crate) use super::out::{Out, one, one_or_null, write_rows};
pub(super) use super::out::{bytes, some_bytes};
use crate::batch::{Column, Sel, Values};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::{Val, and_validity};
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
bytes_kind!(Json);
bytes_kind!(Jsonb);
bytes_kind!(JsonPath);
bytes_kind!(Tsvector);
bytes_kind!(Tsquery);
bytes_kind!(Bm25Query);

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
