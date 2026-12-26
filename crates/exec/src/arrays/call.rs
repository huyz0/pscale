//! How a body over packed values runs over a row and over a batch.

use std::borrow::Cow;

use super::ArrayOp;
use crate::batch::{Column, Sel, Values, push_default};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::func::kernel::{Out, write_rows};
use crate::scalar::eval::Env;
use crate::types::array::{self, ArrayRef, ArrayWriter, Dim, MAX_BYTES};
use crate::types::packed::{self, le};
use crate::types::{Datum, SqlType, TypeKind};

/// An argument, packed; `None` for null.
pub(super) type Arg<'a> = Option<&'a [u8]>;

/// What a body may ask besides its arguments' values.
pub(super) struct Cx<'e> {
    /// The arguments' kinds, where they are not null.
    pub(super) kinds: &'e [TypeKind],
    /// The result's type.
    pub(super) ty: SqlType,
    pub(super) env: &'e Env<'e>,
}

/// Where a body writes its result: behind those of the rows before it.
pub(super) struct Sink<'s, 'e> {
    pub(super) out: &'s mut Out<'e>,
    /// For a result that is an array.
    pub(super) writer: &'s mut ArrayWriter<'e>,
    /// For one element's text.
    pub(super) text: &'s mut String,
}

impl<'e> Sink<'_, 'e> {
    /// The buffer and the writer of an array that begins here, with room for
    /// `bytes` of elements.
    pub(super) fn array(&mut self, bytes: usize) -> Result<(&mut ArrayWriter<'e>, &mut Vec<u8>)> {
        let data = self.out.spare(bytes).map_err(array_too_large)?;
        self.writer.start(data);
        Ok((self.writer, data))
    }

    /// Ends the array.
    pub(super) fn finish(&mut self, dims: &[Dim]) -> Result<bool> {
        let tail = self.writer.tail(dims.len());
        let data = self.out.spare(tail).map_err(array_too_large)?;
        self.writer.finish(dims, data);
        Ok(true)
    }

    /// Gives `b` as the result, whatever it is.
    pub(super) fn give(&mut self, b: &[u8]) -> Result<bool> {
        self.out.put(b)?;
        Ok(true)
    }

    /// Gives a number, if there is one.
    pub(super) fn int(&mut self, v: Option<i32>) -> Result<bool> {
        match v {
            Some(v) => self.give(&v.to_le_bytes()),
            None => Ok(false),
        }
    }

    pub(super) fn bool(&mut self, v: bool) -> Result<bool> {
        self.give(&[u8::from(v)])
    }
}

/// The error of a value past the longest, as arrays word it.
fn array_too_large(e: ExecError) -> ExecError {
    match e.state {
        SqlState::ProgramLimitExceeded => array::too_large(MAX_BYTES),
        _ => e,
    }
}

/// An argument that is not null as an `integer`.
pub(super) fn int(a: Arg<'_>) -> i32 {
    a.map_or(0, |b| i32::from_le_bytes(le(b)))
}

/// An argument that is not null as an array.
pub(super) fn array<'a>(a: Arg<'a>) -> ArrayRef<'a> {
    ArrayRef::of(a.expect("not null"))
}

/// The most arguments of an operation that is not `ARRAY[..]`: an array,
/// two bounds for each of six dimensions, and what is assigned to it.
const MOST: usize = 14;

fn writer_of<'e>(ty: SqlType, env: &Env<'e>) -> ArrayWriter<'e> {
    ArrayWriter::new(ty.kind.element().unwrap_or(ty.kind), env.budget)
}

pub(super) fn row(op: &ArrayOp, args: &[Datum], ty: SqlType, env: &Env<'_>) -> Result<Datum> {
    let packed: Vec<Option<Cow<'_, [u8]>>> = args
        .iter()
        .map(|d| match d.bytes() {
            _ if d.is_null() => None,
            Some(b) => Some(Cow::Borrowed(b)),
            None => {
                let mut b = Vec::new();
                packed::pack(d, &mut b);
                Some(Cow::Owned(b))
            }
        })
        .collect();
    let kinds: Vec<TypeKind> = args.iter().map(|d| d.kind().unwrap_or(ty.kind)).collect();
    let args: Vec<Arg<'_>> = packed.iter().map(Option::as_deref).collect();
    let cx = Cx {
        kinds: &kinds,
        ty,
        env,
    };
    let mut out = Out::new(env.budget);
    let mut sink = Sink {
        out: &mut out,
        writer: &mut writer_of(ty, env),
        text: &mut String::new(),
    };
    Ok(match op.run(&cx, &args, &mut sink)? {
        true => packed::unpack(ty.kind, out.written()),
        false => Datum::Null,
    })
}

/// One argument of a batch.
enum Source<'a> {
    /// The same on every row.
    Same(Option<Vec<u8>>),
    /// A column that holds bytes.
    Bytes(&'a Column),
    /// Another column, and the row's value packed.
    Fixed(&'a Column, Vec<u8>),
}

pub(super) fn batch<'e>(
    op: &ArrayOp,
    args: &[Val<'_>],
    ty: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'e>,
) -> Result<Val<'static>> {
    let kinds: Vec<TypeKind> = args.iter().map(|a| a.ty().kind).collect();
    let cx = Cx {
        kinds: &kinds,
        ty,
        env,
    };
    let mut sources: Vec<Source<'_>> = args.iter().map(Source::new).collect();
    let (mut writer, mut text) = (writer_of(ty, env), String::new());
    // Whether row `i` has a result, which is then written.
    let mut run = |i: usize, out: &mut Out<'e>| -> Result<bool> {
        sources.iter_mut().for_each(|s| s.pack(i));
        let (writer, text) = (&mut writer, &mut text);
        let mut sink = Sink { out, writer, text };
        match &sources[..] {
            [a] => op.run(&cx, &[a.get(i)], &mut sink),
            [a, b] => op.run(&cx, &[a.get(i), b.get(i)], &mut sink),
            [a, b, c] => op.run(&cx, &[a.get(i), b.get(i), c.get(i)], &mut sink),
            _ if sources.len() <= MOST => {
                let mut args = [None; MOST];
                args.iter_mut()
                    .zip(&sources)
                    .for_each(|(a, s)| *a = s.get(i));
                op.run(&cx, &args[..sources.len()], &mut sink)
            }
            _ => {
                let args: Vec<Arg<'_>> = sources.iter().map(|s| s.get(i)).collect();
                op.run(&cx, &args, &mut sink)
            }
        }
    };
    let mut validity = None;
    let mut null = |i| {
        validity
            .get_or_insert_with(|| Bitmap::all_set(n))
            .set(i, false)
    };
    if packed::width(ty.kind).is_none() {
        let (offsets, out) = write_rows(n, sel, env.budget, |i, out| {
            if !run(i, out)? {
                null(i);
            }
            Ok(())
        })?;
        return Ok(out.column(ty, offsets, validity));
    }
    // Each result is written alone, and moved to its column.
    let mut values = Values::with_capacity(ty, n)?;
    let mut out = Out::new(env.budget);
    let (mut next, mut res) = (0, Ok(()));
    let mut row = |i: usize| -> Result<()> {
        for _ in next..i {
            push_default(&mut values)?;
        }
        next = i + 1;
        out.clear();
        match run(i, &mut out)? {
            true => push_packed(&mut values, ty.kind, out.written()),
            false => {
                null(i);
                push_default(&mut values)?;
            }
        }
        Ok(())
    };
    sel.for_each(|i| {
        if res.is_ok() {
            res = row(i);
        }
    });
    res?;
    for _ in next..n {
        push_default(&mut values)?;
    }
    Ok(Val::Col(Cow::Owned(Column {
        ty,
        values,
        validity,
        charge: None,
    })))
}

impl<'a> Source<'a> {
    fn new(v: &'a Val<'_>) -> Source<'a> {
        match v {
            Val::Const(d, _) => Source::Same((!d.is_null()).then(|| {
                let mut b = Vec::new();
                packed::pack(d, &mut b);
                b
            })),
            Val::Col(c) => match &c.values {
                Values::Bytes { .. } => Source::Bytes(c),
                _ => Source::Fixed(c, Vec::new()),
            },
        }
    }

    /// Makes row `i` ready to [`Source::get`].
    fn pack(&mut self, i: usize) {
        if let Source::Fixed(c, b) = self {
            b.clear();
            if c.is_valid(i) {
                c.pack(i, b);
            }
        }
    }

    fn get(&self, i: usize) -> Arg<'_> {
        match self {
            Source::Same(b) => b.as_deref(),
            Source::Bytes(c) => c.is_valid(i).then(|| c.values.bytes(i)),
            Source::Fixed(_, b) => (!b.is_empty()).then_some(b),
        }
    }
}

/// Appends the packed value of a fixed width at the start of `b`.
pub(crate) fn push_packed(values: &mut Values, kind: TypeKind, b: &[u8]) {
    match values {
        Values::Bool(v) => v.push(b[0]),
        Values::I16(v) => v.push(i16::from_le_bytes(le(b))),
        Values::I32(v) => v.push(i32::from_le_bytes(le(b))),
        Values::I64(v) if kind.is_oid() => v.push(u32::from_le_bytes(le(b)).into()),
        Values::I64(v) if kind == TypeKind::Char => v.push(b[0].into()),
        Values::I64(v) => v.push(i64::from_le_bytes(le(b))),
        Values::F32(v) => v.push(f32::from_le_bytes(le(b))),
        Values::F64(v) => v.push(f64::from_le_bytes(le(b))),
        Values::U128(v) if kind == TypeKind::TimeTz => v.push(packed::timetz(b).key()),
        Values::U128(v) => v.push(u128::from_be_bytes(le(b))),
        Values::Interval(v) => v.push(packed::interval(b)),
        Values::Numeric(v) => v.push(packed::numeric(b)),
        Values::Bytes { .. } => {}
    }
}
