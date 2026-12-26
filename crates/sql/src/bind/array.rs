//! `ARRAY[..]`, subscripts and slices, and `ANY` and `ALL` over arrays.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{AArrayExpr, AExpr, AIndices, AIndirection, Node};

use super::{Binder, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{AggCall, ArrayForm, Bounds, Expr, Form, Rel, SubqueryKind, Value};
use crate::resolve::{self, Ctx, can_coerce};
use crate::types::{
    self, BOOL, CHAR, INT2VECTOR, INT4, JSONB, NAME, OIDVECTOR, Oid, SqlType, TEXT, UNKNOWN,
    element_type, is_polymorphic, is_supported, subscript_type, type_name,
};

/// `jsonb_extract_path`, which is `#>` too.
const JSONB_EXTRACT_PATH: Oid = 3217;
/// `raw_array_subscript_handler`.
const BYTE_OF_NAME: Oid = 6180;

/// `MAXDIM`.
const MAX_DIMS: usize = 6;

impl Binder<'_> {
    /// `transformArrayExpr`; `target` is the array type a cast gives it.
    pub(super) fn array_expr(
        &mut self,
        a: &AArrayExpr,
        target: Option<SqlType>,
    ) -> SqlResult<Expr> {
        self.depth += 1;
        let r = match self.depth > super::MAX_DEPTH {
            true => Err(SqlError::stack_depth()),
            false => self.array_expr_inner(a, target),
        };
        self.depth -= 1;
        r
    }

    fn array_expr_inner(&mut self, a: &AArrayExpr, target: Option<SqlType>) -> SqlResult<Expr> {
        let mut args = Vec::with_capacity(a.elements.len());
        let mut nested = false;
        for e in &a.elements {
            let bound = match inner(e) {
                // An `ARRAY` inside is of the whole one's type.
                Some(N::AArrayExpr(a)) => self.array_expr(a, target)?,
                _ => self.expr(e)?,
            };
            nested |= element_type(bound.ty().oid).is_some();
            args.push(bound);
        }
        let locs: Vec<i32> = a.elements.iter().map(location).collect();
        let (oid, args) = match target {
            Some(array) => {
                let element = element_type(array.oid).unwrap_or(array.oid);
                let to = SqlType {
                    oid: if nested { array.oid } else { element },
                    ..array
                };
                let mut out = Vec::with_capacity(args.len());
                for (e, &loc) in args.into_iter().zip(&locs) {
                    let from = e.ty().oid;
                    let e = self.coerce(e, to, Ctx::Explicit, loc)?;
                    out.push(e.ok_or_else(|| {
                        self.err_at(
                            SqlState::CANNOT_COERCE,
                            format!(
                                "cannot cast type {} to {}",
                                type_name(from),
                                type_name(to.oid)
                            ),
                            loc,
                        )
                    })?);
                }
                (array.oid, out)
            }
            None if args.is_empty() => {
                return Err(self
                    .err_at(
                        SqlState::INDETERMINATE_DATATYPE,
                        "cannot determine type of empty array",
                        a.location,
                    )
                    .with_hint(
                        "Explicitly cast to the desired type, for example ARRAY[]::integer[].",
                    ));
            }
            None => {
                let ty = self.common_type(&args, &locs, "ARRAY")?;
                let args = self.coerce_all(args, ty, &locs, "ARRAY")?;
                let missing = |mut e: SqlError| {
                    e.position = crate::error::char_position(self.sql, a.location);
                    e
                };
                let oid = match nested {
                    true => ty.oid,
                    false => types::array_type_or_error(ty.oid).map_err(missing)?,
                };
                (oid, args)
            }
        };
        // exprTypmod: a modifier that all elements share.
        let first = args.first().map_or(-1, |e| e.ty().typmod);
        let shared = args.iter().all(|e| e.ty().typmod == first);
        Ok(Expr::Array {
            form: ArrayForm::Build { nested },
            args,
            ty: SqlType::with_typmod(oid, if shared { first } else { -1 }),
        })
    }

    /// `transformIndirection`, of subscripts and the fields of a function's rows: no other type
    /// here has any.
    pub(super) fn indirection(&mut self, a: &AIndirection) -> SqlResult<Expr> {
        let empty = Node::default();
        let base = a.arg.as_deref().unwrap_or(&empty);
        let field = matches!(a.indirection.first().and_then(inner), Some(N::String(_)));
        self.reads_field = field && matches!(inner(base), Some(N::FuncCall(_)));
        let mut left = &a.indirection[..];
        let mut value = match self.column_of(base, left)? {
            Some(column) => {
                left = &left[1..];
                column
            }
            None => self.expr(base)?,
        };
        let mut subscripts = Vec::with_capacity(left.len());
        for i in left {
            if let Some(N::AIndices(i)) = inner(i) {
                subscripts.push(&**i);
                continue;
            }
            let fields = super::sets::fields(&value);
            if let Some(N::String(name)) = inner(i)
                && subscripts.is_empty()
                && let Expr::Set { column, ty, .. } = &mut value
                && !fields.is_empty()
            {
                let Some(at) = fields.iter().position(|f| f.0 == name.sval) else {
                    let e = format!(
                        "could not identify column \"{}\" in record data type",
                        name.sval
                    );
                    return Err(self.err_at(SqlState::UNDEFINED_COLUMN, e, location(base)));
                };
                (*column, *ty) = (at as u16, fields[at].1);
                continue;
            }
            if let Some(N::String(name)) = inner(i) {
                let of = match subscripts.is_empty() {
                    true => value.clone(),
                    false => self.subscripted(value.clone(), &subscripts, location(base))?,
                };
                if of.ty().oid == types::RECORD {
                    value = self.field(of, &name.sval, location(base))?;
                    subscripts.clear();
                    continue;
                }
            }
            let ty = match subscripts.is_empty() {
                true => value.ty(),
                false => self.subscripted(value, &subscripts, location(base))?.ty(),
            };
            let ty = self.shown(ty);
            return Err(match inner(i) {
                Some(N::String(field)) => self.err_at(
                    SqlState::WRONG_OBJECT_TYPE,
                    format!(
                        "column notation .{} applied to type {ty}, which is not a composite type",
                        field.sval
                    ),
                    location(base),
                ),
                _ => SqlError::new(
                    SqlState::WRONG_OBJECT_TYPE,
                    format!("type {ty} is not composite"),
                ),
            });
        }
        match subscripts.is_empty() {
            true => Ok(value),
            false => self.subscripted(value, &subscripts, location(base)),
        }
    }

    /// The type of the elements that subscripts of an `array` name.
    pub(super) fn element_of(&self, array: SqlType, loc: i32) -> SqlResult<Oid> {
        subscript_type(array.oid).ok_or_else(|| {
            self.err_at(
                SqlState::DATATYPE_MISMATCH,
                format!(
                    "cannot subscript type {} because it does not support subscripting",
                    self.shown(array)
                ),
                loc,
            )
        })
    }

    /// `e`, an array of the same elements where it is an `int2vector` or `oidvector`.
    pub(super) fn as_array(&mut self, e: Expr, loc: i32) -> SqlResult<Expr> {
        match (e.ty().oid, subscript_type(e.ty().oid)) {
            (INT2VECTOR | OIDVECTOR, Some(of)) => {
                let array = SqlType::new(types::array_type_or_error(of)?);
                self.coerce_implicit(e, array, loc)
            }
            _ => Ok(e),
        }
    }

    /// The arguments of a function or an operator, each [as an array](Self::as_array) where it
    /// takes one of any type.
    pub(super) fn as_arrays(
        &mut self,
        args: Vec<Expr>,
        declared: &[Oid],
        loc: i32,
    ) -> SqlResult<Vec<Expr>> {
        let is_any = |i| {
            let of = declared.get(i);
            matches!(of, Some(&(types::ANYARRAY | types::ANYCOMPATIBLEARRAY)))
        };
        let own = |e: &Expr| Some(e.ty()).filter(|t| matches!(t.oid, INT2VECTOR | OIDVECTOR));
        let given = args.iter().enumerate();
        let Some(vector) = given.filter(|(i, _)| is_any(*i)).find_map(|(_, e)| own(e)) else {
            return Ok(args);
        };
        // A literal beside one is read as it is, without braces.
        let each = |(i, e): (usize, Expr)| match e.ty().oid {
            _ if !is_any(i) => Ok(e),
            // `anycompatiblearray` finds one array type for both, and reads it with braces.
            UNKNOWN if declared.get(i) != Some(&types::ANYARRAY) => Ok(e),
            UNKNOWN => {
                let e = self.coerce_implicit(e, vector, loc)?;
                self.as_array(e, loc)
            }
            _ => self.as_array(e, loc),
        };
        args.into_iter().enumerate().map(each).collect()
    }

    /// `transformContainerSubscripts` of an array.
    fn subscripted(&mut self, value: Expr, of: &[&AIndices], loc: i32) -> SqlResult<Expr> {
        let array = value.ty();
        if array.oid == JSONB {
            let path = self.json_path(of)?.0;
            let args = vec![value, path];
            return Ok(Expr::Func {
                oid: JSONB_EXTRACT_PATH,
                args,
                ty: array,
                form: Form::Subscript,
            });
        }
        if array.oid == NAME {
            return self.byte_of_name(value, of);
        }
        let element = self.element_of(array, loc)?;
        let value = self.as_array(value, loc)?;
        let array = value.ty();
        let mut args = vec![value];
        let (form, oid) = match self.subscripts(of, &mut args)? {
            Some(bounds) => (ArrayForm::Slice(bounds), array.oid),
            None => (ArrayForm::Element, element),
        };
        Ok(Expr::Array {
            form,
            args,
            ty: SqlType { oid, ..array },
        })
    }

    /// `array_get_element` of a `name`, an array of 64 `"char"`s from 0 on.
    fn byte_of_name(&mut self, name: Expr, of: &[&AIndices]) -> SqlResult<Expr> {
        let mut args = vec![name];
        if self.subscripts(of, &mut args)?.is_some() {
            return Err(SqlError::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                "slices of fixed-length arrays not implemented",
            ));
        }
        let ty = SqlType::new(CHAR);
        if args.len() > 2 {
            // It has one dimension, but the others are computed too.
            let fails = |e: &Expr| !matches!(e, Expr::Const { .. } | Expr::Col { .. });
            if args[2..].iter().any(fails) {
                return Err(SqlError::unsupported(
                    "a name with several computed subscripts",
                ));
            }
            args.truncate(2);
            args[1] = Expr::Const {
                value: Value::Null,
                ty: SqlType::new(INT4),
                slot: None,
            };
        }
        Ok(Expr::Func {
            oid: BYTE_OF_NAME,
            args,
            ty,
            form: Form::Subscript,
        })
    }

    /// Puts the subscripts behind `args`; gives a slice's bounds, or `None` for an element.
    pub(super) fn subscripts(
        &mut self,
        of: &[&AIndices],
        args: &mut Vec<Expr>,
    ) -> SqlResult<Option<Vec<Bounds>>> {
        let is_slice = of.iter().any(|i| i.is_slice);
        let mut bounds = Vec::with_capacity(of.len());
        for i in of {
            // Beside a slice, a lone subscript is an upper bound from 1.
            let one = is_slice && !i.is_slice;
            bounds.push(Bounds {
                lower: one || i.lidx.is_some(),
                upper: i.uidx.is_some(),
            });
            if one {
                args.push(Expr::Const {
                    value: Value::Int(1),
                    ty: SqlType::new(INT4),
                    slot: None,
                });
            }
            for n in [&i.lidx, &i.uidx].into_iter().flatten() {
                let e = self.expr(n)?;
                let e = self.coerce(e, SqlType::new(INT4), Ctx::Assignment, location(n))?;
                args.push(e.ok_or_else(|| {
                    let message = "array subscript must have type integer";
                    // exprLocation knows no place for a subscript itself.
                    let at = match inner(n) {
                        Some(N::AIndirection(_)) => -1,
                        _ => location(n),
                    };
                    self.err_at(SqlState::DATATYPE_MISMATCH, message, at)
                })?);
            }
        }
        if of.len() > MAX_DIMS {
            return Err(SqlError::new(
                SqlState::PROGRAM_LIMIT_EXCEEDED,
                format!(
                    "number of array dimensions ({}) exceeds the maximum allowed ({MAX_DIMS})",
                    of.len()
                ),
            ));
        }
        Ok(is_slice.then_some(bounds))
    }

    /// `jsonb_subscript_transform`: the subscripts of a `jsonb` as an array of texts, and whether
    /// the first is a number.
    pub(super) fn json_path(&mut self, of: &[&AIndices]) -> SqlResult<(Expr, bool)> {
        if of.iter().any(|i| i.is_slice) {
            let first = of[0].uidx.as_ref().or(of[0].lidx.as_ref());
            let message = "jsonb subscript does not support slices";
            // exprLocation knows no place for a subscript itself.
            let at = first.map_or(-1, |n| match inner(n) {
                Some(N::AIndirection(_)) => -1,
                _ => location(n),
            });
            return Err(self.err_at(SqlState::DATATYPE_MISMATCH, message, at));
        }
        let text = SqlType::new(TEXT);
        let mut numbered = false;
        let mut path = Vec::with_capacity(of.len());
        for (i, n) in of.iter().filter_map(|i| i.uidx.as_deref()).enumerate() {
            let e = self.expr(n)?;
            let from = e.ty().oid;
            let number = from != UNKNOWN && can_coerce(&[from], &[INT4], Ctx::Implicit);
            if !(number || can_coerce(&[from], &[TEXT], Ctx::Implicit)) {
                let message = format!("subscript type {} is not supported", type_name(from));
                let hint = "jsonb subscript must be coercible to either integer or text.";
                let e = self.err_at(SqlState::DATATYPE_MISMATCH, message, location(n));
                return Err(e.with_hint(hint));
            }
            numbered |= number && i == 0;
            let e = match number {
                true => self.coerce_implicit(e, SqlType::new(INT4), location(n))?,
                false => e,
            };
            let given = e.ty().oid == TEXT;
            let e = self.coerce(e, text, Ctx::Explicit, location(n))?;
            let e = e.ok_or_else(|| SqlError::internal("a subscript is no text"))?;
            path.push(if given { e } else { e.written(Form::Plain) });
        }
        let path = Expr::Array {
            form: ArrayForm::Build { nested: false },
            args: path,
            ty: SqlType::new(types::array_type_or_error(TEXT)?),
        };
        Ok((path, numbered))
    }

    /// `make_scalar_array_op` of `x op ANY (a)` and `x op ALL (a)`.
    pub(super) fn any_all(&mut self, a: &AExpr, name: &str, all: bool) -> SqlResult<Expr> {
        let empty = Node::default();
        let left = self.expr(a.lexpr.as_deref().unwrap_or(&empty))?;
        let right = self.expr(a.rexpr.as_deref().unwrap_or(&empty))?;
        let (lt, at) = (left.ty().oid, right.ty().oid);
        let wrong = |b: &Self, what: &str| {
            let message = format!("op ANY/ALL (array) requires {what}");
            b.err_at(SqlState::WRONG_OBJECT_TYPE, message, a.location)
        };
        let rt = match at {
            UNKNOWN => UNKNOWN,
            _ => subscript_type(at).ok_or_else(|| wrong(self, "array on right side"))?,
        };
        let op = resolve::oper(name, Some(lt), rt).map_err(|mut e| {
            e.position = crate::error::char_position(self.sql, a.location);
            e
        })?;
        if op.result != BOOL {
            return Err(wrong(self, "operator to yield boolean"));
        }
        // The element would be an array itself, which no array has.
        if is_polymorphic(op.right) {
            types::array_type_or_error(lt).map_err(|mut e| {
                e.position = crate::error::char_position(self.sql, a.location);
                e
            })?;
        }
        let array = types::array_type(op.right)
            .filter(|t| is_supported(*t))
            .ok_or_else(|| SqlError::unsupported(&format!("operator {name} ANY and ALL")))?;
        let args = vec![
            self.coerce_implicit(left, SqlType::new(op.left), a.location)?,
            {
                let right = self.as_array(right, a.location)?;
                self.coerce_implicit(right, SqlType::new(array), a.location)?
            },
        ];
        Ok(Expr::Array {
            form: ArrayForm::Any { op: op.oid, all },
            args,
            ty: SqlType::new(BOOL),
        })
    }

    /// `ARRAY (SELECT ..)`: an array of the rows of `rel`, in their order; an empty one over none.
    pub(super) fn array_of(&mut self, rel: Rel, correlated: bool, at: i32) -> SqlResult<Expr> {
        let output = rel.output();
        let [(id, of)] = output[..] else {
            return Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                "subquery must return only one column",
                at,
            ));
        };
        let oid = match element_type(of.oid) {
            Some(_) => of.oid,
            None => types::array_type_or_error(of.oid)?,
        };
        let ty = SqlType::new(oid);
        let (p, _) = resolve::named_func("array_agg", &[of.oid], &[])?;
        let call = AggCall {
            oid: p.oid,
            name: p.name,
            arg: Some(Expr::Col { id, ty: of }),
            second: None,
            distinct: false,
            order: Vec::new(),
            filter: None,
            direct: Vec::new(),
            ty,
        };
        let all = self.new_col("subquery", "array");
        let rows = Rel::Aggregate {
            input: Box::new(rel),
            groups: Vec::new(),
            aggs: vec![(all, call)],
        };
        let none = Expr::Const {
            value: Value::Str("{}".into()),
            ty,
            slot: None,
        };
        let args = vec![Expr::Col { id: all, ty }, none];
        let result = self.new_col("subquery", "array");
        Ok(Expr::Subquery {
            kind: SubqueryKind::Scalar,
            rel: Box::new(Rel::Project {
                input: Box::new(rows),
                exprs: vec![(result, Expr::Coalesce { args, ty })],
            }),
            ty: SqlType { oid, ..of },
            correlated,
        })
    }
}
