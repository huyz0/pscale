//! Lowering bound expressions to the executor's: column ids become ordinals of the input,
//! Postgres's operator and function OIDs become the executor's operators and functions, and
//! literals become typed values. What the executor cannot express is refused with `0A000`.

use pscale_exec::arrays::ArrayFunc;
use pscale_exec::expr::{AggFunc, BinaryOp, Expr as X, Func, Ordered, UnaryOp};
use pscale_exec::plan::SortKey as XSort;
use pscale_exec::types::{Datum, SqlType as XType, TypeKind};

use super::operator::{binary_op, function_of, op_row, unsupported_func, unsupported_op};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, BoolTest, CastKind, ColId, Expr, SortKey, Value};
use crate::pgcat::{OpRow, pg};
use crate::types::{self, Oid, SqlType};

/// The executor's type for a bound type, or `0A000`.
pub(crate) fn ty(t: SqlType) -> SqlResult<XType> {
    let oid = if t.oid == types::UNKNOWN {
        types::TEXT
    } else {
        t.oid
    };
    let kind = TypeKind::of_oid(oid)
        .ok_or_else(|| SqlError::unsupported(&format!("type {}", types::type_name(oid))))?;
    Ok(XType {
        kind,
        typmod: t.typmod,
    })
}

/// The executor's error as the statement's.
pub fn from_exec(e: pscale_exec::ExecError) -> SqlError {
    let code: [u8; 5] = e.state.code().as_bytes().try_into().unwrap_or(*b"XX000");
    let mut out = SqlError::new(crate::error::SqlState(code), e.message);
    out.detail = e.detail.map(Into::into);
    out.hint = e.hint.map(Into::into);
    out.context = e.context.map(Into::into);
    out
}

/// Lowers expressions over one input whose columns are `layout`, in order.
pub(crate) struct Lowerer<'a> {
    /// The input's column ids, by ordinal.
    pub layout: &'a [ColId],
}

impl Lowerer<'_> {
    pub(super) fn sort_keys(&self, keys: &[SortKey]) -> SqlResult<Vec<XSort>> {
        let key = |k: &SortKey| {
            Ok(XSort {
                expr: self.expr(&k.expr)?,
                descending: k.descending,
                nulls_first: k.nulls_first,
            })
        };
        keys.iter().map(key).collect()
    }

    fn col(&self, id: ColId) -> SqlResult<usize> {
        self.layout
            .iter()
            .position(|c| *c == id)
            .ok_or_else(|| SqlError::internal(&format!("column {id} is not in the input")))
    }

    /// Lowers `e`.
    pub(crate) fn expr(&self, e: &Expr) -> SqlResult<X> {
        Ok(match e {
            Expr::Col { id, .. } => X::Column(self.col(*id)?),
            Expr::Const { value, ty: t, .. } => literal(value, *t)?,
            Expr::Param { n, ty: t } => X::Param {
                index: *n,
                ty: ty(*t)?,
            },
            Expr::Cast { arg, ty: t, kind } => {
                if let Some(text) = interval_literal(e) {
                    return read_interval(self.expr(text)?, *t);
                }
                let a = self.expr(arg)?;
                match kind {
                    // A relabelling changes no value; only one that drops a typmod, as a merged
                    // join column of differing typmods does, shows in the plan's types.
                    CastKind::Relabel if arg.ty() == *t => a,
                    CastKind::Relabel if arg.ty().oid == t.oid => a.cast(ty(*t)?),
                    CastKind::Typmod { explicit: false } => a.assign_cast(ty(*t)?),
                    _ => a.cast(ty(*t)?),
                }
            }
            Expr::Op { oid, args, ty: t } => self.op(*oid, args, *t)?,
            Expr::Array { form, args, ty: t } => self.array(form, args, *t)?,
            Expr::Func { oid, args, ty: t } => self.func(*oid, args, *t)?,
            Expr::And(args) => X::And(self.list(args)?),
            Expr::Or(args) => X::Or(self.list(args)?),
            Expr::Not(a) => self.expr(a)?.unary(UnaryOp::Not),
            Expr::IsNull { arg, negated } => self.expr(arg)?.unary(if *negated {
                UnaryOp::IsNotNull
            } else {
                UnaryOp::IsNull
            }),
            Expr::BoolTest { arg, test } => {
                let a = self.expr(arg)?;
                a.unary(match test {
                    BoolTest::IsTrue => UnaryOp::IsTrue,
                    BoolTest::IsNotTrue => UnaryOp::IsNotTrue,
                    BoolTest::IsFalse => UnaryOp::IsFalse,
                    BoolTest::IsNotFalse => UnaryOp::IsNotFalse,
                    BoolTest::IsUnknown => UnaryOp::IsNull,
                    BoolTest::IsNotUnknown => UnaryOp::IsNotNull,
                })
            }
            Expr::Distinct { eq, args, negated } => {
                let (l, r) = self.pair(*eq, args)?;
                l.binary(
                    if *negated {
                        BinaryOp::IsNotDistinctFrom
                    } else {
                        BinaryOp::IsDistinctFrom
                    },
                    r,
                )
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
                ..
            } => X::Case {
                operand: match operand {
                    Some((o, eq)) => Some(Box::new(self.side(o, *eq)?)),
                    None => None,
                },
                whens: whens
                    .iter()
                    .map(|(c, r)| {
                        let when = match operand {
                            Some((_, eq)) => self.side(c, *eq)?,
                            None => self.expr(c)?,
                        };
                        Ok((when, self.expr(r)?))
                    })
                    .collect::<SqlResult<_>>()?,
                otherwise: otherwise
                    .as_deref()
                    .map(|o| self.expr(o).map(Box::new))
                    .transpose()?,
            },
            Expr::Coalesce { args, .. } => X::Coalesce(self.list(args)?),
            Expr::Extreme { greatest, args, ty } => {
                let one = types::element_type(ty.oid).unwrap_or(ty.oid);
                if !types::is_comparable(one) {
                    // Postgres looks for it once it has folded constants, so that it does not
                    // miss one in a branch that is never taken; it has no place to show.
                    let of = types::type_name(ty.oid);
                    return Err(SqlError::new(
                        SqlState::UNDEFINED_FUNCTION,
                        format!("could not identify a comparison function for type {of}"),
                    ));
                }
                X::Extreme {
                    greatest: *greatest,
                    args: self.list(args)?,
                }
            }
            Expr::NullIf { eq, args, .. } => self.null_if(*eq, args)?,
            Expr::InList { arg, list, op, all } => {
                let row = op_row(*op)?;
                let negated = match (row.name, *all) {
                    ("=", false) => false,
                    ("<>", true) => true,
                    _ => return Err(SqlError::unsupported("this IN list in the executor")),
                };
                let common = common_kind(row, arg)?;
                let side = |e: &Expr| widen(self.expr(e)?, e.ty(), common);
                X::InList {
                    arg: Box::new(side(arg)?),
                    list: list.iter().map(side).collect::<SqlResult<_>>()?,
                    negated,
                }
            }
            Expr::Init { index, ty: t } => X::InitRef {
                index: *index,
                ty: ty(*t)?,
            },
            Expr::Set { .. } => return Err(SqlError::internal("a set outside its node")),
            Expr::Agg { .. } => return Err(SqlError::internal("an aggregate outside its node")),
            Expr::Subquery { .. } => {
                return Err(SqlError::unsupported("this subquery in the executor"));
            }
        })
    }

    pub(super) fn list(&self, args: &[Expr]) -> SqlResult<Vec<X>> {
        args.iter().map(|a| self.expr(a)).collect()
    }

    /// `NULLIF`, whose value is the first argument's own.
    fn null_if(&self, op: Oid, args: &[Expr]) -> SqlResult<X> {
        let [l, r] = args else {
            return Err(SqlError::internal("NULLIF takes two operands"));
        };
        let row = op_row(op)?;
        let common = common_kind(row, l)?;
        let (own, right) = (ty(l.ty())?, widen(self.expr(r)?, r.ty(), common)?);
        // A number returns from the wider type unchanged; a date may be past the times it is
        // compared with, and the executor converts it only to compare.
        let number = own.kind != common && own.kind.is_numeric();
        let mut left = self.expr(l)?;
        if own.kind != common && Func::comparable(own.kind, common).is_none() {
            left = widen(left, l.ty(), common)?;
        }
        let e = X::NullIf {
            left: Box::new(left),
            right: Box::new(right),
        };
        Ok(if number { e.cast(own) } else { e })
    }

    /// `e` as the kind that `op` compares in.
    fn side(&self, e: &Expr, op: Oid) -> SqlResult<X> {
        let row = op_row(op)?;
        widen(self.expr(e)?, e.ty(), common_kind(row, e)?)
    }

    /// The two operands of a comparison, cast to one kind as the operator compares them.
    fn pair(&self, op: Oid, args: &[Expr]) -> SqlResult<(X, X)> {
        let [l, r] = args else {
            return Err(SqlError::internal("a comparison takes two operands"));
        };
        let row = op_row(op)?;
        let common = common_kind(row, l)?;
        Ok((
            widen(self.expr(l)?, l.ty(), common)?,
            widen(self.expr(r)?, r.ty(), common)?,
        ))
    }

    fn op(&self, oid: Oid, args: &[Expr], result: SqlType) -> SqlResult<X> {
        let row = op_row(oid)?;
        if row.kind == b'l' {
            let [a] = args else {
                return Err(SqlError::internal("a prefix operator takes one operand"));
            };
            return match row.name {
                "-" if ty(a.ty())?.kind.is_numeric() => Ok(self.expr(a)?.unary(UnaryOp::Neg)),
                "+" => self.expr(a),
                _ => self.operator_function(row, args),
            };
        }
        if let Some(f) = ArrayFunc::by_oid(row.proc) {
            return self.array_call(f, args, result);
        }
        let Some(op) = binary_op(row.name) else {
            return self.operator_function(row, args);
        };
        // `textcat`, `textanycat`, `anytextcat` and `byteacat`; other types' are functions.
        let joins = matches!(row.proc, 1258 | 2003 | 2004 | 2011);
        if op == BinaryOp::Concat && !joins {
            return self.operator_function(row, args);
        }
        if op.is_pattern() || joins {
            return self.string_op(op, row, args);
        }
        // Arithmetic of numbers yields their wider kind; other sums are functions.
        let number = |t: Oid| ty(SqlType::new(t)).is_ok_and(|t| t.kind.is_numeric());
        if op.is_arithmetic() && !(number(row.left) && number(row.right)) {
            return self.operator_function(row, args);
        }
        let (l, r) = self.pair(oid, args)?;
        Ok(l.binary(op, r))
    }

    /// An operator that is only a name for a function of the executor's table.
    fn operator_function(&self, row: &OpRow, args: &[Expr]) -> SqlResult<X> {
        let operands: Vec<Oid> = args.iter().map(|a| a.ty().oid).collect();
        let func = function_of(row).ok_or_else(|| unsupported_op(row.name, &operands))?;
        let args = self.list(args)?;
        Ok(X::Func { func, args })
    }

    /// `||` and the pattern operators. `text || anything` is Postgres's `$1 || $2::text`; a
    /// `char(n)` is matched with its padding.
    fn string_op(&self, op: BinaryOp, row: &OpRow, args: &[Expr]) -> SqlResult<X> {
        let [l, r] = args else {
            return Err(SqlError::internal("a string operator takes two operands"));
        };
        let side = |e: &Expr| -> SqlResult<X> {
            let t = ty(e.ty())?;
            let x = self.expr(e)?;
            Ok(match t.kind {
                TypeKind::Text | TypeKind::Varchar | TypeKind::Name => x,
                TypeKind::Bpchar if op.is_pattern() => x,
                TypeKind::Bytea if row.left == row.right => x,
                _ => x.cast(XType::TEXT),
            })
        };
        if op.is_pattern() && row.left == types::BYTEA {
            return Err(unsupported_op(row.name, &[row.left, row.right]));
        }
        Ok(side(l)?.binary(op, side(r)?))
    }

    fn func(&self, oid: Oid, args: &[Expr], result: SqlType) -> SqlResult<X> {
        if let Some(f) = ArrayFunc::by_oid(oid) {
            return self.array_call(f, args, result);
        }
        let mut lowered = self.list(args)?;
        // Those that are SQL functions of others.
        let oid = match (oid, &lowered[..]) {
            // `quote_literal(anyelement)` and `quote_nullable(anyelement)`: of the argument's text.
            (1285 | 1290, _) => {
                lowered = lowered.into_iter().map(|x| x.cast(XType::TEXT)).collect();
                if oid == 1285 { 1283 } else { 1289 }
            }
            // `text(name)` and `text("char")`, which the executor has as casts.
            (406 | 946, [_]) => return Ok(lowered.remove(0).cast(XType::TEXT)),
            // `substring($1, similar_to_escape($2, $3))`.
            (2074, [_, _, _]) => {
                let args = lowered.split_off(1);
                let func = Func::by_oid(1986).ok_or_else(|| SqlError::internal("no function"))?;
                lowered.push(X::Func { func, args });
                2073
            }
            _ => oid,
        };
        let Some(func) = Func::by_oid(oid) else {
            let p = pg().procs.iter().find(|p| p.oid == oid);
            let p = p.ok_or_else(|| {
                SqlError::internal(&format!("function {oid} is not in the catalog"))
            })?;
            return Err(unsupported_func(p.name, &p.args));
        };
        Ok(X::Func {
            func,
            args: lowered,
        })
    }
}

/// The executor's aggregate for a `pg_proc` aggregate.
pub(crate) fn agg_func(a: &AggCall) -> SqlResult<AggFunc> {
    if a.arg.is_none() {
        return Ok(AggFunc::CountStar);
    }
    Ok(match AggFunc::named(a.name) {
        // `percentile_cont` and `percentile_disc` have two forms each.
        Some(AggFunc::Ordered(f)) if a.direct.iter().any(|e| takes_each(f, e)) => {
            AggFunc::Ordered(f.each())
        }
        Some(f) => f,
        None => {
            let what = format!("aggregate {} in the executor", a.name);
            return Err(SqlError::unsupported(&what));
        }
    })
}

/// Whether `e`, the direct argument of `f`, is an array of what `f` takes.
fn takes_each(f: Ordered, e: &Expr) -> bool {
    !f.is_rank() && types::element_type(e.ty().oid).is_some()
}

/// The string of `e`, if `e` is an interval literal of a type with fields or a precision.
pub(crate) fn interval_literal(e: &Expr) -> Option<&Expr> {
    match e {
        Expr::Cast { arg, ty: t, .. } if t.oid == types::INTERVAL && t.typmod >= 0 => {
            match &**arg {
                Expr::Cast { arg, ty, .. }
                    if (ty.oid, arg.ty().oid) == (types::INTERVAL, types::UNKNOWN) =>
                {
                    Some(arg)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// `text` read as an interval literal of type `t`, whose fields say what a number without a unit
/// counts.
pub(crate) fn read_interval(text: X, t: SqlType) -> SqlResult<X> {
    let typmod = X::Literal {
        value: Datum::Int4(t.typmod),
        ty: XType::of(TypeKind::Int4),
    };
    let read = X::Func {
        func: Func::interval_literal(),
        args: vec![text.cast(XType::TEXT), typmod],
    };
    Ok(read.cast(ty(t)?))
}

/// The kind both operands of an operator are compared in, `left` being the first: the
/// wider of a cross-type integer or float pair, a date widened to the timestamp it meets.
pub(super) fn common_kind(row: &OpRow, left: &Expr) -> SqlResult<TypeKind> {
    let (l, r) = (row.left, row.right);
    // Two arrays of one type.
    if types::is_polymorphic(l) {
        return Ok(ty(left.ty())?.kind);
    }
    let (a, b) = (ty(SqlType::new(l))?.kind, ty(SqlType::new(r))?.kind);
    if a == b {
        return Ok(a);
    }
    if (a, b) == (TypeKind::Xid, TypeKind::Int4) {
        return Ok(a);
    }
    let rank = |k: TypeKind| match k {
        TypeKind::Int2 => Some((0, 1)),
        TypeKind::Int4 => Some((0, 2)),
        TypeKind::Int8 => Some((0, 3)),
        TypeKind::Float4 => Some((1, 1)),
        TypeKind::Float8 => Some((1, 2)),
        TypeKind::Name => Some((3, 1)),
        TypeKind::Text => Some((3, 2)),
        TypeKind::Date => Some((2, 1)),
        TypeKind::Timestamp => Some((2, 2)),
        TypeKind::TimestampTz => Some((2, 3)),
        _ => None,
    };
    match (rank(a), rank(b)) {
        (Some((fa, ra)), Some((fb, rb))) if fa == fb => Ok(if ra >= rb { a } else { b }),
        _ => Err(unsupported_op("a cross-type operator", &[l, r])),
    }
}

/// `e`, of type `from`, cast to `kind` when it is another kind.
pub(super) fn widen(e: X, from: SqlType, kind: TypeKind) -> SqlResult<X> {
    let from = ty(from)?.kind;
    if from == kind {
        return Ok(e);
    }
    Ok(match Func::comparable(from, kind) {
        Some(func) => X::Func {
            func,
            args: vec![e],
        },
        None => e.cast(XType::of(kind)),
    })
}

/// The digits of a `numeric` literal as a float, which its value rounded once is. `None` for what
/// a `numeric` must read first: another spelling, a zero's sign, and what a float cannot hold.
fn float(s: &str, kind: TypeKind) -> Option<Datum> {
    let plain = s.contains('_').then(|| s.replace('_', ""));
    let s = plain.as_deref().unwrap_or(s);
    match kind {
        TypeKind::Float8 => {
            let v: f64 = s.parse().ok()?;
            (v.is_finite() && v != 0.0).then_some(Datum::Float8(v))
        }
        TypeKind::Float4 => {
            let v: f32 = s.parse().ok()?;
            (v.is_finite() && v != 0.0).then_some(Datum::Float4(v))
        }
        _ => None,
    }
}

/// A bound literal as the executor's: a string of a non-text type is cast from text, so
/// its conversion error is raised when the plan is folded.
pub(crate) fn literal(value: &Value, t: SqlType) -> SqlResult<X> {
    let xt = ty(t)?;
    let text = |s: &str| X::Literal {
        value: Datum::Text(s.into()),
        ty: XType::TEXT,
    };
    Ok(match value {
        Value::Null => X::null(xt),
        Value::Bool(b) => X::Literal {
            value: Datum::Bool(*b),
            ty: xt,
        },
        Value::Int(i) => {
            let value = match xt.kind {
                TypeKind::Int2 => i16::try_from(*i).ok().map(Datum::Int2),
                TypeKind::Int4 => i32::try_from(*i).ok().map(Datum::Int4),
                TypeKind::Int8 => Some(Datum::Int8(*i)),
                _ => None,
            };
            match value {
                Some(value) => X::Literal { value, ty: xt },
                None => text(&i.to_string()).cast(xt),
            }
        }
        Value::Numeric(s) if let Some(value) = float(s, xt.kind) => X::Literal { value, ty: xt },
        Value::Numeric(s) if matches!(xt.kind, TypeKind::Float4 | TypeKind::Float8) => {
            text(s).cast(XType::of(TypeKind::Numeric)).cast(xt)
        }
        Value::Numeric(s) | Value::Str(s) => {
            if matches!(xt.kind, TypeKind::Text) && xt.typmod < 0 {
                text(s)
            } else {
                text(s).cast(xt)
            }
        }
    })
}
