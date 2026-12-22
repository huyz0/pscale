//! Functions of a template: `to_char`, `to_date`, `to_timestamp` and
//! `to_number`. A template is read when it changes, for most batches once.

use std::cell::RefCell;

use super::kernel::{
    Arg, Date, Float4, Float8, Int4, Int8, Interval, Num, Num as Numeric, Out, Reader, Text,
    Timestamp, TimestampTz, bytes, one, partial, write_rows,
};
use super::{Entry, Run};
use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::eval::Val;
use crate::eval::room::Room;
use crate::memory::MemoryBudget;
use crate::scalar::datetime;
use crate::scalar::eval::Env;
use crate::scalar::fmt::date_out::{self, Moment};
use crate::scalar::fmt::number::NumberTemplate;
use crate::scalar::fmt::shown::Digits;
use crate::scalar::fmt::{DateTemplate, date_make, number_in};
use crate::types::{Datum, SqlType, TypeKind};

/// What a function reads its template into.
trait Template: Sized {
    /// Bytes it may take for each byte of its text.
    const SIZE: usize;
    fn read(text: &str) -> Result<Self>;
}

impl Template for DateTemplate {
    const SIZE: usize = DateTemplate::SIZE;
    fn read(text: &str) -> Result<DateTemplate> {
        Ok(DateTemplate::read(text))
    }
}

impl Template for NumberTemplate {
    // Its parts, and a digit for each in a number to be laid out.
    const SIZE: usize = NumberTemplate::SIZE + 1;
    fn read(text: &str) -> Result<NumberTemplate> {
        NumberTemplate::read(text)
    }
}

/// A template and the memory it takes.
struct Read<T>(
    T,
    #[expect(dead_code, reason = "held until it is dropped")] Option<Reserved>,
);

type Reserved = crate::memory::Reservation;

fn read<T: Template>(text: &[u8], budget: Option<&MemoryBudget>) -> Result<Read<T>> {
    let held = Room::new(budget).beside(text.len().saturating_mul(T::SIZE))?;
    // A `text` is UTF-8.
    T::read(&String::from_utf8_lossy(text)).map(|t| Read(t, held))
}

/// The templates of a batch's rows: read when the text changes.
struct Templates<'a, T> {
    texts: Reader<'a, Text>,
    last: RefCell<Option<(&'a [u8], Read<T>)>>,
    budget: Option<&'a MemoryBudget>,
}

impl<'a, T: Template> Templates<'a, T> {
    fn new(v: &'a Val<'_>, budget: Option<&'a MemoryBudget>) -> Templates<'a, T> {
        Templates {
            texts: Reader::new(v),
            last: RefCell::new(None),
            budget,
        }
    }

    /// Runs `f` with row `i`'s template; `None` where it is empty.
    #[inline]
    fn with<R>(&self, i: usize, f: impl FnOnce(&T) -> Result<R>) -> Result<Option<R>> {
        let text = self.texts.get(i);
        if text.is_empty() {
            return Ok(None);
        }
        let mut last = self.last.borrow_mut();
        match &*last {
            Some((seen, t)) if *seen == text => f(&t.0),
            _ => f(&last.insert((text, read(text, self.budget)?)).1.0),
        }
        .map(Some)
    }
}

/// `f` over one row's template.
fn with<T: Template, R>(
    text: &Datum,
    env: &Env<'_>,
    f: impl FnOnce(&T) -> Result<R>,
) -> Result<Option<R>> {
    match Text::of(text) {
        b"" => Ok(None),
        text => f(&read(text, env.budget)?.0).map(Some),
    }
}

fn write(t: &DateTemplate, m: &Moment<'_>, out: &mut Out<'_>) -> Result<()> {
    date_out::write(t, m, out.spare(t.widest())?)
}

/// `to_char` of a time: null where it is infinite or the template empty.
macro_rules! moments {
    ($($oid:literal ($v:ident: $k:ident) $env:ident $finite:expr => $moment:expr;)*) => {
        &[$(Entry {
            oid: $oid,
            name: "to_char",
            args: &[<$k as Arg>::KIND, TypeKind::Text],
            ret: TypeKind::Text,
            stable: true,
            run: Run::Partial(
                |args, n, sel, $env| {
                    let values = Reader::<$k>::new(&args[0]);
                    let templates = Templates::<DateTemplate>::new(&args[1], $env.budget);
                    let mut valid = Bitmap::all_set(n);
                    let given = super::kernel::validity(args);
                    let (offsets, out) = write_rows(n, sel, $env.budget, |i, out| {
                        if given.as_ref().is_some_and(|g| !g.get(i)) {
                            valid.set(i, false);
                            return Ok(());
                        }
                        let $v = values.get(i);
                        let done = match $finite {
                            true => templates.with(i, |t| write(t, &$moment, out))?,
                            false => None,
                        };
                        if done.is_none() {
                            valid.set(i, false);
                        }
                        Ok(())
                    })?;
                    Ok(out.column(SqlType::TEXT, offsets, Some(valid)))
                },
                |args, $env| {
                    let $v = <$k as Arg>::of(&args[0]);
                    if !$finite {
                        return Ok(Datum::Null);
                    }
                    let shown = with(&args[1], $env, |t| {
                        one(TypeKind::Text, $env.budget, |out| write(t, &$moment, out))
                    })?;
                    Ok(shown.unwrap_or(Datum::Null))
                },
            ),
        },)*]
    };
}

/// `to_char` of times.
pub(super) static TIMES: &[Entry] = moments! {
    2049 (v: Timestamp) env datetime::is_finite(v) => Moment::local(v);
    1770 (v: TimestampTz) env datetime::is_finite(v) => Moment::at(v, &env.style.zone);
    1768 (v: Interval) env v.is_finite() => Moment::interval(v);
};

/// `to_char` of a number: the empty string by an empty template.
macro_rules! numbers {
    ($($oid:literal $k:ident $f:ident;)*) => {
        &[$(Entry {
            oid: $oid,
            name: "to_char",
            args: &[<$k as Arg>::KIND, TypeKind::Text],
            ret: TypeKind::Text,
            stable: true,
            run: Run::Strict(
                |args, n, sel, env| {
                    let values = Reader::<$k>::new(&args[0]);
                    let templates = Templates::<NumberTemplate>::new(&args[1], env.budget);
                    let digits = RefCell::new(Digits::default());
                    bytes(TypeKind::Text, args, n, sel, env.budget, |i, out| {
                        let digits = &mut *digits.borrow_mut();
                        templates
                            .with(i, |t| digits.$f(t, values.get(i), out.spare(t.widest())?))
                            .map(|_| ())
                    })
                },
                |args, env| {
                    one(TypeKind::Text, env.budget, |out| {
                        with(&args[1], env, |t: &NumberTemplate| {
                            Digits::default().$f(t, <$k as Arg>::of(&args[0]), out.spare(t.widest())?)
                        })
                        .map(|_| ())
                    })
                },
            ),
        },)*]
    };
}

/// `to_char` of numbers.
pub(super) static NUMBERS: &[Entry] = numbers! {
    1772 Num numeric;
    1773 Int4 int4;
    1774 Int8 int8;
    1775 Float4 float4;
    1776 Float8 float8;
};

/// Functions that read a text by a template.
macro_rules! inputs {
    ($($oid:literal $name:literal $r:ident $t:ty, $empty:ident,
        |$text:ident, $template:ident, $env:ident| = $body:expr;)*) => {
        &[$(Entry {
            oid: $oid,
            name: $name,
            args: &[TypeKind::Text, TypeKind::Text],
            ret: <$r as Arg>::KIND,
            stable: true,
            run: Run::Partial(
                |args, n, sel, $env| {
                    let texts = Reader::<Text>::new(&args[0]);
                    let templates = Templates::<$t>::new(&args[1], $env.budget);
                    partial::<$r>(args, n, sel, |i| {
                        let $text = texts.get(i);
                        let read = templates.with(i, |$template| $body)?;
                        inputs!(@$empty read, $text, $env, $template $t, $body)
                    })
                },
                |args, $env| {
                    let $text = Text::of(&args[0]);
                    let read = with::<$t, _>(&args[1], $env, |$template| $body)?;
                    let v: Result<Option<_>> = inputs!(@$empty read, $text, $env, $template $t, $body);
                    Ok(v?.map_or(Datum::Null, Datum::$r))
                },
            ),
        },)*]
    };
    (@null $read:ident, $text:ident, $env:ident, $template:ident $t:ty, $body:expr) => {
        Ok($read)
    };
    // A template of nothing reads nothing, and gives the first moment.
    (@first $read:ident, $text:ident, $env:ident, $template:ident $t:ty, $body:expr) => {
        match $read {
            Some(v) => Ok(Some(v)),
            None => {
                let $template = &<$t>::read("");
                $body.map(Some)
            }
        }
    };
}

/// `to_date`, `to_timestamp` and `to_number`.
pub(super) static INPUTS: &[Entry] = inputs! {
    1780 "to_date" Date DateTemplate, first, |s, t, _env| = date_make::date(s, t);
    1778 "to_timestamp" TimestampTz DateTemplate, first, |s, t, env| =
        date_make::timestamptz(s, t, env.style);
    1777 "to_number" Numeric NumberTemplate, null, |s, t, _env| = number_in::number(s, t);
};
