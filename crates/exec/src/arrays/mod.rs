//! What expressions do with arrays: build them, take elements and slices
//! out of them, test a value against each element, and the functions that
//! take or give arrays of any type (OQ-66).
//!
//! An operation is one body over packed values (`types::packed`), which a
//! row and a batch both run, so that they cannot differ.

mod any;
mod assign;
mod build;
mod call;
mod change;
mod find;
mod funcs;
mod ident;
mod json;
mod make;
mod record;
mod slice;
mod table;
#[cfg(test)]
mod tests;
mod text;

pub use any::Test;
pub(crate) use any::hash;
pub(crate) use call::push_packed;
pub use funcs::ArrayFunc;
pub(crate) use ident::each_part;
pub(crate) use text::push_groups;

use std::sync::Arc;

use crate::batch::Sel;
use crate::error::Result;
use crate::eval::Val;
use crate::expr::binary_type;
use crate::scalar::eval::Env;
use crate::types::record::Shape;
use crate::types::{Datum, SqlType, TypeKind};

/// An operation on arrays; its operands are an expression's arguments.
#[derive(Clone, Debug, PartialEq)]
pub enum ArrayOp {
    /// `ARRAY[..]`: its elements, or, `nested`, arrays that are each one row
    /// of it.
    Build {
        /// Whether the arguments are arrays.
        nested: bool,
    },
    /// `a[i][j]`: the array, then a subscript for each dimension.
    Element,
    /// `a[i:j][:k]`: the array, then the bounds that are given, those of the
    /// first dimension first.
    Slice(Box<[Bounds]>),
    /// `SET a[i] = x`, or `SET a[i:j] = b` where there are bounds: the array,
    /// the subscripts as in the two above, then the element or the array
    /// that is assigned; gives the array changed.
    Set(Option<Box<[Bounds]>>),
    /// `SET j[a][b] = x`: a `jsonb`, the subscripts as an array of texts, and
    /// the `jsonb` that is assigned; gives the first changed.
    SetJson {
        /// Whether the first subscript is a number, so that a null is taken
        /// for an array and not for an object.
        numbered: bool,
    },
    /// `x op ANY (a)` or, if `all`, `x op ALL (a)`.
    Any {
        /// The operator.
        test: Test,
        /// Whether every element must pass.
        all: bool,
    },
    /// `ROW(..)`, or a whole row: the values of its fields.
    Row(Shape),
    /// `(r).f`: the field of this number, counted from 0, of a record, and its name.
    Field(Arc<(usize, Box<str>)>),
    /// `r IS NULL`: whether every field of a record is null; if false, `r IS NOT NULL`: whether
    /// none is.
    AllNull(bool),
    /// A function.
    Call(ArrayFunc),
}

/// Which bounds of a dimension a slice gives; the array's stand for others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    /// Whether it gives the lower one.
    pub lower: bool,
    /// Whether it gives the upper one.
    pub upper: bool,
}

/// The kind `k` is to a function: a `varchar` is a `text`.
fn plain(k: TypeKind) -> TypeKind {
    match k.element() {
        Some(e) => crate::types::array::tag(e).array().unwrap_or(k),
        None => crate::types::array::tag(k),
    }
}

impl ArrayOp {
    /// Whether it takes arguments of these types and gives the type `ty`.
    pub fn takes(&self, args: &[SqlType], ty: SqlType) -> bool {
        self.result(args, ty)
            .is_some_and(|k| plain(k) == plain(ty.kind))
    }

    fn result(&self, args: &[SqlType], ty: SqlType) -> Option<TypeKind> {
        if let ArrayOp::Build { nested } = self {
            let element = plain(ty.kind.element()?);
            let each = if *nested { plain(ty.kind) } else { element };
            return args
                .iter()
                .all(|t| plain(t.kind) == each)
                .then_some(ty.kind);
        }
        if let ArrayOp::Call(f) = self {
            let kinds: Vec<TypeKind> = args.iter().map(|t| plain(t.kind)).collect();
            return f.ret(&kinds);
        }
        if let ArrayOp::Any { test, .. } = self {
            let [value, array] = args else { return None };
            let element = array.element()?;
            return match test {
                Test::Op(op) => binary_type(*op, *value, element).ok().map(|t| t.kind),
                Test::Func(f) => f.takes(&[value.kind, element.kind]).then(|| f.ret().kind),
            };
        }
        if let ArrayOp::SetJson { .. } = self {
            let kinds = args.iter().map(|t| Some(plain(t.kind)));
            let json = Some(TypeKind::Jsonb);
            return kinds
                .eq([json, text::TEXTS, json])
                .then_some(TypeKind::Jsonb);
        }
        if let ArrayOp::Row(shape) = self {
            let kinds = args.iter().map(|t| t.kind);
            return kinds.eq(shape.kinds()).then_some(TypeKind::Record);
        }
        if let ArrayOp::Field(_) | ArrayOp::AllNull(_) = self {
            let of_record = matches!(args, [r] if r.kind == TypeKind::Record);
            return of_record.then_some(match self {
                ArrayOp::Field(_) => ty.kind,
                _ => TypeKind::Bool,
            });
        }
        let (array, mut bounds) = args.split_first()?;
        let element = array.element()?;
        if let ArrayOp::Set(slice) = self {
            let (value, given) = bounds.split_last()?;
            let of = if slice.is_some() { *array } else { element };
            if plain(value.kind) != plain(of.kind) {
                return None;
            }
            bounds = given;
        }
        let count = |b: &[Bounds]| {
            let each = b
                .iter()
                .map(|b| usize::from(b.lower) + usize::from(b.upper));
            each.sum()
        };
        let (given, kind) = match self {
            ArrayOp::Slice(b) => (count(b), array.kind),
            ArrayOp::Set(Some(b)) => (count(b), array.kind),
            ArrayOp::Set(None) => (bounds.len().max(1), array.kind),
            _ => (bounds.len().max(1), element.kind),
        };
        let ints = bounds.iter().all(|t| t.kind == TypeKind::Int4);
        (ints && bounds.len() == given).then_some(kind)
    }

    /// Whether a null argument makes its result null.
    pub fn is_strict(&self) -> bool {
        match self {
            ArrayOp::Build { .. }
            | ArrayOp::Set(_)
            | ArrayOp::SetJson { .. }
            | ArrayOp::Row(_)
            | ArrayOp::AllNull(_)
            | ArrayOp::Any { .. } => false,
            ArrayOp::Field(_) | ArrayOp::Element | ArrayOp::Slice(_) => true,
            ArrayOp::Call(f) => f.is_strict(),
        }
    }

    /// Whether it may be null though no argument is.
    pub fn may_be_null(&self) -> bool {
        !matches!(
            self,
            ArrayOp::Build { .. }
                | ArrayOp::Slice(_)
                | ArrayOp::Set(_)
                | ArrayOp::SetJson { .. }
                | ArrayOp::Row(_)
                | ArrayOp::AllNull(_)
        )
    }

    /// Whether its result depends on the session or the moment.
    pub fn is_stable(&self) -> bool {
        match self {
            ArrayOp::Any {
                test: Test::Func(f),
                ..
            } => f.is_stable(),
            ArrayOp::Call(f) => f.is_stable(),
            _ => false,
        }
    }

    /// Whether two runs on the same arguments may differ.
    pub fn is_volatile(&self) -> bool {
        matches!(self, ArrayOp::Call(f) if f.is_volatile())
    }

    /// Its result, of type `ty`, over the rows `sel` of a batch of `n`.
    pub(crate) fn kernel(
        &self,
        args: &[Val<'_>],
        ty: SqlType,
        n: usize,
        sel: Sel<'_>,
        env: &Env<'_>,
    ) -> Result<Val<'static>> {
        if !self.is_volatile() && args.iter().all(|a| matches!(a, Val::Const(..))) {
            let values: Vec<Datum> = args.iter().map(constant).collect();
            return Ok(Val::Const(self.call(&values, ty, env)?, ty));
        }
        if let ArrayOp::Any { test, all } = self
            && let Some(v) = any::fast(test, *all, args, n, sel, env)
        {
            return v;
        }
        if let ArrayOp::Element = self
            && let Some(v) = slice::fast(args, ty, n, sel)
        {
            return v;
        }
        if let ArrayOp::Build { nested: false } = self
            && let Some(v) = build::fast(args, ty, n, sel, env)
        {
            return v;
        }
        call::batch(self, args, ty, n, sel, env)
    }

    /// Its result, of type `ty`, on one row's arguments.
    pub(crate) fn call(&self, args: &[Datum], ty: SqlType, env: &Env<'_>) -> Result<Datum> {
        call::row(self, args, ty, env)
    }

    /// The operation's body.
    fn run(
        &self,
        cx: &call::Cx<'_>,
        args: &[call::Arg<'_>],
        out: &mut call::Sink<'_, '_>,
    ) -> Result<bool> {
        if self.is_strict() && args.iter().any(Option::is_none) {
            return Ok(false);
        }
        match self {
            ArrayOp::Build { nested } => build::build(cx, *nested, args, out),
            ArrayOp::Element => slice::element(args, out),
            ArrayOp::Slice(bounds) => slice::slice(bounds, args, out),
            ArrayOp::Set(bounds) => assign::set(bounds.as_deref(), args, out),
            ArrayOp::SetJson { numbered } => json::set_part(*numbered, args, out),
            ArrayOp::Any { test, all } => any::test(cx, test, *all, args, out),
            ArrayOp::Row(shape) => record::build(shape, args, out),
            ArrayOp::Field(f) => record::field(f.0, cx.ty.kind, args, out),
            ArrayOp::AllNull(nulls) => record::all_are(*nulls, args, out),
            ArrayOp::Call(f) => f.run(cx, args, out),
        }
    }
}

fn constant(v: &Val<'_>) -> Datum {
    match v {
        Val::Const(d, _) => d.clone(),
        Val::Col(_) => Datum::Null,
    }
}
