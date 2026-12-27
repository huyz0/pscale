//! Types, values, and expressions of them.

use super::{Code, Reader, Variants, Writer, enum_code, struct_code};
use crate::arrays::{ArrayFunc, ArrayOp, Bounds, Test};
use crate::expr::{AggExpr, AggFunc, BinaryOp, Expr, UnaryOp};
use crate::func::Func;
use crate::row;
use crate::types::array::ArrayRef;
use crate::types::{Datum, Interval, Numeric, SqlType, TimeTz, TypeKind};

impl Code for TypeKind {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.oid().put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        TypeKind::of_oid(u32::take(from)?)
    }
}

impl Code for Func {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.oid().put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        let of = Func::by_oid(u32::take(from)?);
        of.filter(|f| !f.is_stable() && !f.is_volatile())
    }
}

impl Code for ArrayFunc {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.oid().put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        ArrayFunc::by_oid(u32::take(from)?)
    }
}

impl Code for Numeric {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        self.mantissa.put(to)?;
        self.scale.put(to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        Numeric::of_parts(i128::take(from)?, u16::take(from)?)
    }
}

impl Code for [u8; 16] {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        to.out.extend_from_slice(self);
        Some(())
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        from.array()
    }
}

struct_code! {
    SqlType { kind, typmod }
    Interval { months, days, micros }
    TimeTz { micros, zone }
    Bounds { lower, upper }
    AggExpr { func, arg, second, distinct, order, filter, direct }
}

enum_code! {
    Variants for Datum {
        0 => Null,
        1 => Bool(v),
        2 => Int2(v),
        3 => Int4(v),
        4 => Int8(v),
        5 => Float4(v),
        6 => Float8(v),
        7 => Numeric(v),
        8 => Text(v),
        9 => Bpchar(v),
        10 => Bytea(v),
        11 => Date(v),
        12 => Time(v),
        13 => TimeTz(v),
        14 => Timestamp(v),
        15 => TimestampTz(v),
        16 => Interval(v),
        17 => Uuid(v),
        18 => Oid(v),
        19 => Json(v),
        20 => Jsonb(v),
        21 => JsonPath(v),
        22 => Word(kind, v),
        23 => Packed(kind, v),
        24 => Array(v),
    }
    Code for BinaryOp {
        0 => Eq,
        1 => Ne,
        2 => Lt,
        3 => Le,
        4 => Gt,
        5 => Ge,
        6 => IsDistinctFrom,
        7 => IsNotDistinctFrom,
        8 => Add,
        9 => Sub,
        10 => Mul,
        11 => Div,
        12 => Mod,
        13 => Concat,
        14 => Like,
        15 => NotLike,
        16 => ILike,
        17 => NotILike,
    }
    Code for UnaryOp {
        0 => Neg,
        1 => Not,
        2 => IsNull,
        3 => IsNotNull,
        4 => IsTrue,
        5 => IsNotTrue,
        6 => IsFalse,
        7 => IsNotFalse,
    }
    Code for AggFunc {
        0 => CountStar,
        1 => Count,
        2 => Sum,
        3 => Avg,
        4 => Min,
        5 => Max,
        6 => BoolAnd,
        7 => BoolOr,
        8 => BitAnd,
        9 => BitOr,
        10 => BitXor,
        11 => AnyValue,
        12 => VarPop,
        13 => VarSamp,
        14 => StddevPop,
        15 => StddevSamp,
        16 => ArrayAgg,
        17 => StringAgg,
    }
    Code for ArrayOp {
        0 => Build { nested },
        1 => Element,
        2 => Any { test, all },
        3 => Call(func),
    }
    Code for Test {
        0 => Op(op),
        1 => Func(func),
    }
    Variants for Expr {
        0 => Column(at),
        1 => Literal { value, ty },
        2 => Unary { op, arg },
        3 => Binary { op, left, right },
        4 => And(args),
        5 => Or(args),
        6 => Cast { arg, to },
        7 => AssignCast { arg, to },
        8 => Func { func, args },
        9 => Case { operand, whens, otherwise },
        10 => Array { op, args, ty },
        11 => InList { arg, list, negated },
        12 => Coalesce(args),
        13 => Extreme { greatest, args },
        14 => NullIf { left, right },
    }
}

impl Code for Datum {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        Variants::put(self, to)
    }

    /// None for bytes that are no value of their type: whoever computes with one takes it for whole.
    fn take(from: &mut Reader<'_>) -> Option<Self> {
        let value: Datum = Variants::take(from)?;
        let kind = match &value {
            Datum::Array(b) => ArrayRef::new(b)?.element().array()?,
            other => match other.kind() {
                Some(kind) => kind,
                None => return Some(value),
            },
        };
        let whole = |b: &[u8]| {
            let end = u32::try_from(b.len()).ok()?;
            row::are_whole(kind, (&[0, end], b), |_| true).then_some(())
        };
        value.bytes().map_or(Some(()), whole)?;
        Some(value)
    }
}

/// What does not change while the fragment runs is a constant of it.
impl Code for Expr {
    fn put(&self, to: &mut Writer<'_>) -> Option<()> {
        let (value, ty) = match self {
            Expr::Param { index, ty } => (to.with.param(*index)?, *ty),
            Expr::InitRef { index, ty } => (to.with.init(*index)?, *ty),
            e => return Variants::put(e, to),
        };
        Variants::put(&Expr::Literal { value, ty }, to)
    }

    fn take(from: &mut Reader<'_>) -> Option<Self> {
        Variants::take(from)
    }
}
