//! `ARRAY[..]`.

use super::call::{Arg, Cx, Sink};
use crate::batch::{Column, Sel, Values, offset};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::func::kernel::Out;
use crate::scalar::eval::Env;
use crate::types::array::{self, ArrayRef, ArrayWriter, Dim, MAX_DIMS};
use crate::types::{SqlType, TypeKind, packed};

/// `ARRAY[..]` over a batch by the column: where all of the rows are asked for, the elements are of
/// a fixed width and none is null, the arrays are of one length and differ in the elements alone.
pub(super) fn fast(
    args: &[Val<'_>],
    ty: SqlType,
    n: usize,
    sel: Sel<'_>,
    env: &Env<'_>,
) -> Option<Result<Val<'static>>> {
    let element = ty.kind.element()?;
    let width = packed::width(element)?;
    let fits = |a: &Val<'_>| match a {
        Val::Col(c) => c.ty.kind == element && c.validity.is_none(),
        Val::Const(d, _) => !d.is_null(),
    };
    (matches!(sel, Sel::All(_)) && args.len() <= WIDEST && args.iter().all(fits))
        .then(|| columns(args, element, width, ty, n, env))
}

/// The most elements of an array that is made by the column: past them a batch of the arrays
/// would no longer fit in the processor's cache, and in the end not in a column.
const WIDEST: usize = 64;

fn columns(
    args: &[Val<'_>],
    element: TypeKind,
    width: usize,
    ty: SqlType,
    n: usize,
    env: &Env<'_>,
) -> Result<Val<'static>> {
    // The array of a row, with what is the same in each.
    let (mut one, mut item) = (Vec::new(), Vec::new());
    let mut writer = ArrayWriter::new(element, env.budget);
    writer.start(&one);
    for a in args {
        item.clear();
        match a {
            Val::Const(d, _) => packed::pack(d, &mut item),
            Val::Col(_) => item.resize(width, 0),
        }
        writer.push(Some(&item), &mut one)?;
    }
    let len = args.len() as i32;
    writer.finish(&[Dim { len, lower: 1 }], &mut one);
    let mut out = Out::new(env.budget);
    let data = out.spare(one.len() * n)?;
    (0..n).for_each(|_| data.extend_from_slice(&one));
    for (i, a) in args.iter().enumerate() {
        if let Val::Col(c) = a {
            place(c, data, one.len(), i * width);
        }
    }
    let offsets = (0..=n).map(|i| offset(i * one.len()));
    Ok(out.column(ty, offsets.collect::<Result<_>>()?, None))
}

/// Writes the values of `c` into `data`, the first at `at` and each `stride` behind the last.
fn place(c: &Column, data: &mut [u8], stride: usize, at: usize) {
    macro_rules! each {
        ($values:expr) => {
            for (to, v) in data.chunks_exact_mut(stride).zip($values) {
                let b = v.to_le_bytes();
                to[at..at + b.len()].copy_from_slice(&b);
            }
        };
    }
    match (&c.values, c.ty.kind) {
        (Values::I16(v), _) => each!(v),
        (Values::I32(v), _) => each!(v),
        (Values::F64(v), _) => each!(v),
        (Values::I64(v), kind) if packed::width(kind) == Some(8) => each!(v),
        _ => {
            let mut item = Vec::new();
            for (i, to) in data.chunks_exact_mut(stride).enumerate() {
                item.clear();
                c.pack(i, &mut item);
                to[at..at + item.len()].copy_from_slice(&item);
            }
        }
    }
}

/// An array of the arguments, or one whose first dimension runs over them.
pub(super) fn build(
    _: &Cx<'_>,
    nested: bool,
    args: &[Arg<'_>],
    out: &mut Sink<'_, '_>,
) -> Result<bool> {
    let bytes = args.iter().flatten().map(|b| b.len()).sum();
    if nested {
        return stack(args, bytes, out);
    }
    let (writer, data) = out.array(bytes)?;
    args.iter().try_for_each(|a| writer.push(*a, data))?;
    let len = args.len() as i32;
    out.finish(&[Dim { len, lower: 1 }])
}

#[cold]
fn unlike() -> ExecError {
    let message = "multidimensional arrays must have array expressions with matching dimensions";
    ExecError::new(SqlState::ArraySubscriptError, message)
}

/// Arrays of the same dimensions as the parts of one: a null or an empty one
/// is left out, but beside others is an error.
fn stack(args: &[Arg<'_>], bytes: usize, out: &mut Sink<'_, '_>) -> Result<bool> {
    let mut parts = args.iter().flatten().map(|b| ArrayRef::of(b));
    let Some(first) = parts.find(|a| a.len() > 0) else {
        let _ = out.array(0)?;
        return out.finish(&[]);
    };
    let ndim = 1 + first.ndim();
    if ndim > MAX_DIMS {
        return Err(array::too_deep(ndim));
    }
    let mut dims = [Dim { len: 1, lower: 1 }; MAX_DIMS];
    dims[0].len = args.len() as i32;
    for (d, of) in dims[1..].iter_mut().zip(first.dims()) {
        *d = of;
    }
    let dims = &dims[..ndim];
    array::items(dims)?;
    let (writer, data) = out.array(bytes)?;
    for a in args {
        let a = ArrayRef::of(a.ok_or_else(unlike)?);
        if !a.dims().eq(dims[1..].iter().copied()) {
            return Err(unlike());
        }
        writer.extend(&a, 0..a.len(), data)?;
    }
    out.finish(dims)
}

#[cfg(test)]
mod tests {
    use super::super::ArrayOp;
    use super::*;
    use crate::memory::MemoryBudget;
    use crate::testgen::{Rng, value};
    use crate::types::Datum;

    /// Arrays of columns and constants of every kind are those of each row by itself.
    #[test]
    fn arrays_by_the_column_are_those_by_the_row() {
        let mut rng = Rng::new(5);
        for kind in TypeKind::ALL {
            let Some(array) = kind.array().filter(|_| kind != TypeKind::Varchar) else {
                continue;
            };
            let (of, ty, n) = (SqlType::of(kind), SqlType::of(array), 9);
            let values: Vec<Vec<Datum>> = (0..3)
                .map(|_| (0..n).map(|_| value(&mut rng, kind)).collect())
                .collect();
            let column = |v: &Vec<Datum>| Column::from_datums(of, v).unwrap();
            let args = [
                Val::Col(std::borrow::Cow::Owned(column(&values[0]))),
                Val::Const(values[1][0].clone(), of),
                Val::Col(std::borrow::Cow::Owned(column(&values[2]))),
            ];
            let env = Env::default();
            let made = fast(&args, ty, n, Sel::All(n), &env);
            assert_eq!(made.is_some(), packed::width(kind).is_some(), "{kind:?}");
            let Some(Ok(Val::Col(made))) = made else {
                continue;
            };
            for i in 0..n {
                let row = [&values[0][i], &values[1][0], &values[2][i]].map(Clone::clone);
                let op = ArrayOp::Build { nested: false };
                let want = op.call(&row, ty, &env).unwrap();
                assert_eq!(format!("{:?}", made.datum(i)), format!("{want:?}"));
            }
            assert!(fast(&args, ty, n, Sel::Some(&[1]), &env).is_none());
        }
    }
    /// The arrays of a batch count against the budget, all at once.
    #[test]
    fn arrays_past_the_budget_are_refused() {
        let n = 20_000;
        let ints = Column::from_datums(SqlType::INT8, &vec![Datum::Int8(1); n]).unwrap();
        let args = [Val::Col(std::borrow::Cow::Owned(ints))];
        let ty = SqlType::of(TypeKind::Int8.array().unwrap());
        for (bytes, fits) in [(1 << 20, true), (1 << 18, false)] {
            let budget = MemoryBudget::new(bytes);
            let env = Env {
                budget: Some(&budget),
                ..Env::default()
            };
            let made = fast(&args, ty, n, Sel::All(n), &env).unwrap();
            assert_eq!(made.is_ok(), fits, "{bytes}");
        }
    }
}
