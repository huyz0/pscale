//! `transformSubLink`: subqueries in expressions: `EXISTS`, `IN`, `ANY`, `ALL`, `ARRAY(..)` and one value's.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, SubLink, SubLinkType};

use super::{Binder, Clause, OutputColumn, inner, keep_only};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Rel, SubqueryKind};
use crate::types::{BOOL, SqlType, type_name};

impl Binder<'_> {
    /// `transformSubLink`.
    pub(crate) fn sublink(&mut self, s: &SubLink) -> SqlResult<Expr> {
        let refused = match self.clause {
            Clause::Default => Some("cannot use subquery in DEFAULT expression"),
            Clause::Check => Some("cannot use subquery in check constraint"),
            Clause::CopyWhere => Some("cannot use subquery in COPY FROM WHERE condition"),
            Clause::Execute => Some("cannot use subquery in EXECUTE parameter"),
            Clause::IndexExpression | Clause::Key => {
                Some("cannot use subquery in index expression")
            }
            Clause::IndexPredicate => Some("cannot use subquery in index predicate"),
            Clause::Transform => Some("cannot use subquery in transform expression"),
            _ => None,
        };
        if let Some(e) = refused {
            return Err(self.err_at(SqlState::FEATURE_NOT_SUPPORTED, e, s.location));
        }
        let kind = SubLinkType::try_from(s.sub_link_type).unwrap_or(SubLinkType::Undefined);
        let Some(N::SelectStmt(sel)) = s.subselect.as_deref().and_then(inner) else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "subquery expected"));
        };
        let saved = self.clause;
        self.clause = Clause::Other;
        self.scopes.push(super::Scope::default());
        let (sets, windows) = (self.set_calls.len(), self.window_calls.len());
        let bound = self.select_stmt(sel, false);
        self.set_calls.truncate(sets);
        self.window_calls.truncate(windows);
        let scope = self.scopes.pop().unwrap_or_default();
        self.clause = saved;
        let (rel, output) = bound?;
        let ty = output.first().map_or(SqlType::new(BOOL), |c| c.ty);
        let rel = self.draw_sublink(rel, ty, kind == SubLinkType::ArraySublink);
        let correlated = scope.outer_ref;
        match kind {
            SubLinkType::ExistsSublink => Ok(Expr::Subquery {
                kind: SubqueryKind::Exists,
                rel: Box::new(rel),
                ty: SqlType::new(BOOL),
                correlated,
            }),
            SubLinkType::ExprSublink => {
                if output.len() != 1 {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "subquery must return only one column",
                        s.location,
                    ));
                }
                Ok(Expr::Subquery {
                    kind: SubqueryKind::Scalar,
                    rel: Box::new(rel),
                    ty: output[0].ty,
                    correlated,
                })
            }
            SubLinkType::AnySublink | SubLinkType::AllSublink => {
                let all = kind == SubLinkType::AllSublink;
                self.quantified(s, all, (rel, &output), correlated)
            }
            SubLinkType::ArraySublink => self.array_of(rel, correlated, s.location),
            _ => Err(SqlError::unsupported("this subquery form")),
        }
    }
    /// `x op ANY (SELECT ..)`, or `ALL`, and the same of a row `(x, y)` (`make_row_comparison_op`).
    fn quantified(
        &mut self,
        s: &SubLink,
        all: bool,
        (rel, output): (Rel, &[OutputColumn]),
        correlated: bool,
    ) -> SqlResult<Expr> {
        let empty = Node::default();
        let left = s.testexpr.as_deref().unwrap_or(&empty);
        let tests = match inner(left) {
            Some(N::RowExpr(r)) => { r.args.iter() }
                .map(|t| self.expr(t))
                .collect::<SqlResult<Vec<_>>>()?,
            _ => match self.expr(left)? {
                e if !super::record::has_fields(&e) => vec![e],
                Expr::Array { args, .. } => args,
                e => vec![e],
            },
        };
        if tests.len() != output.len() {
            let msg = match output.len() > tests.len() {
                true => "subquery has too many columns",
                false => "subquery has too few columns",
            };
            return Err(self.err_at(SqlState::SYNTAX_ERROR, msg, s.location));
        }
        let name = if s.oper_name.is_empty() {
            "=".to_string()
        } else {
            self.operator(&s.oper_name, s.location)?
        };
        let (mut args, mut ops, mut rights) = (Vec::new(), Vec::new(), Vec::new());
        for (test, c) in tests.into_iter().zip(output) {
            let col = Expr::Col { id: c.id, ty: c.ty };
            let op = self.make_op(&name, Some(test), col, s.location)?;
            let Expr::Op {
                oid,
                args: sides,
                ty,
            } = op
            else {
                return Err(SqlError::internal("operator did not bind"));
            };
            if ty.oid != BOOL {
                return Err(self.err_at(
                    SqlState::DATATYPE_MISMATCH,
                    format!(
                        "row comparison operator must yield type boolean, not type {}",
                        type_name(ty.oid)
                    ),
                    s.location,
                ));
            }
            let Ok([left, right]) = <[Expr; 2]>::try_from(sides) else {
                return Err(SqlError::internal("an operator of two sides"));
            };
            args.push(left);
            rights.push(right);
            ops.push(oid);
        }
        // Whether a row's values are all to be equal, or not all.
        let unequal = match (&name[..], ops.len()) {
            (_, 1) | ("=", _) => false,
            ("<>", _) => true,
            _ => return Err(SqlError::unsupported("this comparison of rows")),
        };
        // As it is written, not as it is computed.
        if self.draw_compared(&rel, &name, all) {
            return Ok(Expr::Subquery {
                kind: SubqueryKind::Any {
                    args,
                    ops,
                    not: false,
                },
                rel: Box::new(rel),
                ty: SqlType::new(BOOL),
                correlated,
            });
        }
        // The subquery's columns may need a coercion to the operators' types: apply it inside the
        // subquery by projecting.
        let own = |(r, c): (&Expr, &OutputColumn)| *r == Expr::Col { id: c.id, ty: c.ty };
        let rel = if rights.iter().zip(output).all(own) {
            keep_only(rel, &output.iter().map(|c| c.id).collect::<Vec<_>>())
        } else {
            let exprs = rights
                .into_iter()
                .map(|r| (self.new_col("subquery", "?column?"), r));
            Rel::Project {
                exprs: exprs.collect(),
                input: Box::new(rel),
            }
        };
        // `ALL` holds where the opposite holds for no row.
        let mut not = false;
        if all || unequal {
            let negators = ops.iter().map(|op| {
                let pg = crate::pgcat::pg();
                let row = pg.op_by_oid.get(op).map(|&i| pg.operators[i].negator);
                row.filter(|oid| *oid != 0)
            });
            match negators.collect::<Option<Vec<_>>>() {
                // Not all are equal: the negators are, and they are to be all false.
                Some(negators) if unequal => {
                    ops = negators;
                    not = !all;
                }
                Some(negators) if ops.len() == 1 => ops = negators,
                _ => not = true,
            }
        }
        let any = Expr::Subquery {
            kind: SubqueryKind::Any { args, ops, not },
            rel: Box::new(rel),
            ty: SqlType::new(BOOL),
            correlated,
        };
        Ok(match all {
            true => Expr::Not(Box::new(any)),
            false => any,
        })
    }
}
