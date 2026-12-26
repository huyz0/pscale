//! `transformAExpr`: operators, `IN`, `BETWEEN`, `LIKE`, `IS DISTINCT FROM` and `NULLIF`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{AExpr, AExprKind, Node, SubLinkType};

use super::record::has_fields;
use super::{Binder, inner, last_name, location, qualifier};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::Expr;
use crate::resolve::{self};
use crate::types::{self, BOOL, SqlType, is_supported, type_name};

impl Binder<'_> {
    /// `transformNullTest`.
    pub(super) fn null_test(&mut self, of: &Node, negated: bool, fields: bool) -> SqlResult<Expr> {
        let arg = self.expr(of)?;
        // It does not coerce, so an unknown parameter stays undetermined.
        let arg = match self.leave_untyped(&arg) {
            true => arg,
            false => self.resolve_unknown_as_text(arg),
        };
        if fields && arg.ty().oid == types::RECORD {
            return Ok(self.row_null_test(arg, negated));
        }
        Ok(Expr::IsNull {
            arg: Box::new(arg),
            negated,
        })
    }

    /// `transformAExpr`.
    pub(crate) fn a_expr(&mut self, a: &AExpr) -> SqlResult<Expr> {
        let kind = AExprKind::try_from(a.kind).unwrap_or(AExprKind::Undefined);
        let name = self.operator(&a.name, a.location)?;
        let empty = Node::default();
        let l = a.lexpr.as_deref();
        let r = a.rexpr.as_deref().unwrap_or(&empty);
        match kind {
            AExprKind::AexprOp => {
                if let (Some(N::RowExpr(_)), Some(N::SubLink(s))) = (l.and_then(inner), inner(r))
                    && s.sub_link_type == SubLinkType::ExprSublink as i32
                {
                    return Err(SqlError::unsupported("comparing a row with a subquery's"));
                }
                let left = match l {
                    Some(l) => Some(self.expr(l)?),
                    None => None,
                };
                let right = self.expr(r)?;
                match left {
                    Some(left) => self.compare(&name, left, right, a.location),
                    None => self.make_op(&name, None, right, a.location),
                }
            }
            AExprKind::AexprDistinct | AExprKind::AexprNotDistinct => {
                let negated = kind == AExprKind::AexprNotDistinct;
                let l = l.unwrap_or(&empty);
                // `transformAExprDistinct`: from a bare NULL it is a test for null of the other.
                let null = |n: &Node| matches!(inner(n), Some(N::AConst(c)) if c.isnull);
                if null(r) {
                    return self.null_test(l, !negated, false);
                } else if null(l) {
                    return self.null_test(r, !negated, false);
                }
                let left = self.expr(l)?;
                let right = self.expr(r)?;
                if let (Expr::Array { args: l, .. }, Expr::Array { args: r, .. }) = (&left, &right)
                    && has_fields(&left)
                    && has_fields(&right)
                {
                    return self.distinct_rows(l, r, negated, a.location);
                }
                let Expr::Op { oid, args, .. } =
                    self.make_op("=", Some(left), right, a.location)?
                else {
                    return Err(SqlError::new(SqlState::INTERNAL_ERROR, "= did not bind"));
                };
                Ok(Expr::Distinct {
                    eq: oid,
                    args,
                    negated,
                })
            }
            AExprKind::AexprNullif => {
                let left = self.expr(l.unwrap_or(&empty))?;
                let right = self.expr(r)?;
                let Expr::Op { oid, args, ty: rt } =
                    self.make_op("=", Some(left), right, a.location)?
                else {
                    return Err(SqlError::new(SqlState::INTERNAL_ERROR, "= did not bind"));
                };
                if rt.oid != BOOL {
                    return Err(self.err_at(
                        SqlState::DATATYPE_MISMATCH,
                        "NULLIF requires = operator to yield boolean",
                        a.location,
                    ));
                }
                // The result is the operator's left input type, as transformAExprNullIf makes it.
                let ty = args[0].ty();
                Ok(Expr::NullIf { eq: oid, args, ty })
            }
            AExprKind::AexprIn => self.in_list(a, &name),
            // With `ESCAPE`, or for `SIMILAR TO`, the parser has wrapped the pattern in a
            // call that rewrites it.
            AExprKind::AexprLike | AExprKind::AexprIlike | AExprKind::AexprSimilar => {
                let left = self.expr(l.unwrap_or(&empty))?;
                let right = self.expr(r)?;
                self.make_op(&name, Some(left), right, a.location)
            }
            AExprKind::AexprBetween
            | AExprKind::AexprNotBetween
            | AExprKind::AexprBetweenSym
            | AExprKind::AexprNotBetweenSym => self.between(a, kind),
            AExprKind::AexprOpAny | AExprKind::AexprOpAll => {
                self.any_all(a, &name, kind == AExprKind::AexprOpAll)
            }
            AExprKind::Undefined => Err(SqlError::new(SqlState::SYNTAX_ERROR, "bad expression")),
        }
    }

    /// The operator that `names` say, with the schema if they do, which must exist.
    pub(super) fn operator(&self, names: &[Node], location: i32) -> SqlResult<String> {
        let name = last_name(names);
        match qualifier(names) {
            None => Ok(name.to_string()),
            Some(s) => {
                self.known_schema(s, location)?;
                Ok(format!("{s}.{name}"))
            }
        }
    }

    /// `x BETWEEN a AND b`: `x >= a AND x <= b`, as Postgres 17 rewrites it.
    fn between(&mut self, a: &AExpr, kind: AExprKind) -> SqlResult<Expr> {
        let empty = Node::default();
        let bounds: Vec<&Node> = match a.rexpr.as_deref().and_then(inner) {
            Some(N::List(l)) => l.items.iter().collect(),
            _ => Vec::new(),
        };
        let [lo, hi] = bounds.as_slice() else {
            return Err(SqlError::new(
                SqlState::SYNTAX_ERROR,
                "BETWEEN needs two bounds",
            ));
        };
        let x = a.lexpr.as_deref().unwrap_or(&empty);
        let range = |b: &mut Self, lo: &Node, hi: &Node, not: bool| -> SqlResult<Expr> {
            let (op1, op2) = if not { ("<", ">") } else { (">=", "<=") };
            let x1 = b.expr(x)?;
            let l = b.expr(lo)?;
            let e1 = b.compare(op1, x1, l, a.location)?;
            let x2 = b.expr(x)?;
            let h = b.expr(hi)?;
            let e2 = b.compare(op2, x2, h, a.location)?;
            for e in [&e1, &e2] {
                b.no_set(e, if not { "OR" } else { "AND" }, super::location(x))?;
            }
            Ok(if not {
                Expr::Or(vec![e1, e2])
            } else {
                Expr::And(vec![e1, e2])
            })
        };
        match kind {
            AExprKind::AexprBetween => range(self, lo, hi, false),
            AExprKind::AexprNotBetween => range(self, lo, hi, true),
            AExprKind::AexprBetweenSym => {
                let e1 = range(self, lo, hi, false)?;
                let e2 = range(self, hi, lo, false)?;
                Ok(Expr::Or(vec![e1, e2]))
            }
            _ => {
                let e1 = range(self, lo, hi, true)?;
                let e2 = range(self, hi, lo, true)?;
                Ok(Expr::And(vec![e1, e2]))
            }
        }
    }

    /// `transformAExprIn`: one operator over the common type when there is one, else a chain
    /// of separately resolved operators.
    fn in_list(&mut self, a: &AExpr, name: &str) -> SqlResult<Expr> {
        let empty = Node::default();
        let written: Vec<Node> = match a.rexpr.as_deref().and_then(inner) {
            Some(N::List(l)) => l.items.clone(),
            _ => Vec::new(),
        };
        let all = name == "<>";
        let left = self.expr(a.lexpr.as_deref().unwrap_or(&empty))?;
        let mut list = Vec::with_capacity(written.len());
        for i in &written {
            list.push(self.expr(i)?);
        }
        // What reads a column of this query takes no part in the type of the others.
        let items = self.scopes.last().map_or(&[][..], |s| &s.items);
        let reads = |e: &Expr| {
            let mut ids = Vec::new();
            e.columns(&mut ids);
            let mut own = items.iter().flat_map(|i| &i.cols);
            !ids.is_empty() && own.any(|c| ids.contains(&c.id))
        };
        let constant: Vec<bool> = list.iter().map(|e| !reads(e)).collect();
        let mut types: Vec<u32> = vec![left.ty().oid];
        types.extend(
            list.iter()
                .zip(&constant)
                .filter(|(_, c)| **c)
                .map(|(e, _)| e.ty().oid),
        );
        let mut terms = Vec::with_capacity(list.len());
        if left.ty().oid != types::RECORD
            && let Some(common) = resolve::select_common(&types)
            && types.len() > 2
            // `verify_common_type`.
            && types.iter().all(|&t| resolve::can_coerce(&[t], &[common], resolve::Ctx::Implicit))
        {
            // Postgres's `make_scalar_array_op`: only the list is of the common type.
            let op = resolve::oper(name, Some(left.ty().oid), common).map_err(|mut e| {
                e.position = crate::error::char_position(self.sql, a.location);
                e
            })?;
            if op.result == BOOL && !types::is_polymorphic(op.right) {
                let arg = self.coerce_implicit(left.clone(), SqlType::new(op.left), a.location)?;
                let (mut same, mut rest) = (Vec::with_capacity(list.len()), Vec::new());
                for ((e, n), constant) in list.into_iter().zip(&written).zip(constant) {
                    if constant {
                        let e = self.coerce_implicit(e, SqlType::new(common), location(n))?;
                        // `cidr` has the operators of `inet`.
                        same.push(self.coerce_implicit(e, SqlType::new(op.right), location(n))?);
                    } else {
                        rest.push(e);
                    }
                }
                terms.push(Expr::InList {
                    arg: Box::new(arg),
                    list: same,
                    op: op.oid,
                    all,
                });
                list = rest;
            }
        }
        for e in list {
            terms.push(self.compare(name, left.clone(), e, a.location)?);
        }
        Ok(match terms.len() {
            1 => terms.remove(0),
            _ if all => Expr::And(terms),
            _ => Expr::Or(terms),
        })
    }

    /// `get_sort_group_operators` for a key that rows are grouped by or made distinct on: its
    /// type must have an equality.
    pub(super) fn compared(&self, ty: SqlType, loc: i32) -> SqlResult<()> {
        self.keyed(ty, "an equality", loc)
    }

    /// The same for a key that rows are sorted by: its type must have an order.
    pub(super) fn ordered(&self, ty: SqlType, loc: i32) -> SqlResult<()> {
        self.keyed(ty, "an ordering", loc)
            .map_err(|e| e.with_hint("Use an explicit ordering operator or modify the query."))
    }

    fn keyed(&self, ty: SqlType, what: &str, loc: i32) -> SqlResult<()> {
        let has = match what {
            "an ordering" => types::is_ordered,
            _ => types::is_comparable,
        };
        if self.every_field(ty, has) {
            return Ok(());
        }
        if matches!(ty.oid, types::RECORD | types::RECORDARRAY) {
            // Postgres finds out when it comes to compare two.
            return Err(SqlError::unsupported("rows of such fields as a key"));
        }
        Err(self.err_at(
            SqlState::UNDEFINED_FUNCTION,
            format!(
                "could not identify {what} operator for type {}",
                self.shown(ty)
            ),
            loc,
        ))
    }

    /// `make_op`: resolves the operator and coerces its arguments.
    pub(crate) fn make_op(
        &mut self,
        name: &str,
        left: Option<Expr>,
        right: Expr,
        loc: i32,
    ) -> SqlResult<Expr> {
        let lt = left.as_ref().map(|e| e.ty().oid);
        let rt = right.ty().oid;
        let op = resolve::oper(name, lt, rt).map_err(|mut e| {
            e.position = crate::error::char_position(self.sql, loc);
            let left = left.as_ref().map(Expr::ty);
            let both: Vec<_> = left.into_iter().chain([right.ty()]).collect();
            self.naming(e, &both)
        })?;
        if let Some(left) = &left {
            self.alike(left.ty(), right.ty())?;
        }
        let declared: Vec<u32> = match left {
            Some(_) => vec![op.left, op.right],
            None => vec![op.right],
        };
        let operands = left.into_iter().chain([right]).collect();
        let operands = self.as_arrays(operands, &declared, loc)?;
        let inputs: Vec<u32> = operands.iter().map(|e| e.ty().oid).collect();
        let result = resolve::resolve_polymorphic(op.result, &inputs, &declared)?;
        let mut args = Vec::with_capacity(2);
        for (e, d) in operands.into_iter().zip(&declared) {
            let target = if types::is_polymorphic(*d) {
                SqlType::new(
                    resolve::resolve_polymorphic(*d, &inputs, &declared).unwrap_or(e.ty().oid),
                )
            } else {
                SqlType::new(*d)
            };
            args.push(self.coerce_implicit(e, target, loc)?);
        }
        if !is_supported(result)
            || declared
                .iter()
                .any(|d| !is_supported(*d) && !types::is_polymorphic(*d))
        {
            return Err(SqlError::unsupported(&format!(
                "operator {}({})",
                name,
                declared
                    .iter()
                    .map(|d| type_name(*d))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        self.ranks |= super::ranked::RANKS.contains(&op.oid);
        let ty = self.of_same_rows(result, &args);
        Ok(Expr::Op {
            oid: op.oid,
            args,
            ty,
        })
    }
}
