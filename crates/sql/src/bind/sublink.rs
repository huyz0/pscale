//! `transformSubLink`: subqueries in expressions: `EXISTS`, `IN`, `ANY`, `ALL`, `ARRAY(..)` and one value's.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, SubLink, SubLinkType};

use super::{Binder, Clause, inner};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, SubqueryKind, Value};
use crate::types::{BOOL, SqlType, type_name};

impl Binder<'_> {
    /// `transformSubLink`.
    pub(crate) fn sublink(&mut self, s: &SubLink) -> SqlResult<Expr> {
        let refused = match self.clause {
            Clause::Default => Some("cannot use subquery in DEFAULT expression"),
            Clause::Check => Some("cannot use subquery in check constraint"),
            Clause::CopyWhere => Some("cannot use subquery in COPY FROM WHERE condition"),
            Clause::Execute => Some("cannot use subquery in EXECUTE parameter"),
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
                // A row on the left compares column by column (make_row_comparison_op).
                if let Some(N::RowExpr(r)) = s.testexpr.as_deref().and_then(inner) {
                    if r.args.len() == output.len() {
                        return Err(SqlError::unsupported("row constructors"));
                    }
                    let msg = if output.len() > r.args.len() {
                        "subquery has too many columns"
                    } else {
                        "subquery has too few columns"
                    };
                    return Err(self.err_at(SqlState::SYNTAX_ERROR, msg, s.location));
                }
                if output.len() != 1 {
                    let msg = if output.len() > 1 {
                        "subquery has too many columns"
                    } else {
                        "subquery has too few columns"
                    };
                    return Err(self.err_at(SqlState::SYNTAX_ERROR, msg, s.location));
                }
                let name = if s.oper_name.is_empty() {
                    "=".to_string()
                } else {
                    self.operator(&s.oper_name, s.location)?
                };
                let empty = Node::default();
                let test = self.expr(s.testexpr.as_deref().unwrap_or(&empty))?;
                let col = Expr::Col {
                    id: output[0].id,
                    ty: output[0].ty,
                };
                let Expr::Op { oid, args, ty } =
                    self.make_op(&name, Some(test), col, s.location)?
                else {
                    return Err(SqlError::new(
                        SqlState::INTERNAL_ERROR,
                        "operator did not bind",
                    ));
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
                let mut args = args;
                let right = args.pop().unwrap_or(Expr::Const {
                    value: Value::Null,
                    ty,
                    slot: None,
                });
                let left = args.pop().unwrap_or(Expr::Const {
                    value: Value::Null,
                    ty,
                    slot: None,
                });
                // The subquery's column may need a coercion to the operator's right type:
                // apply it inside the subquery by projecting.
                let rel = if right
                    == (Expr::Col {
                        id: output[0].id,
                        ty: output[0].ty,
                    }) {
                    rel
                } else {
                    let id = self.new_col("subquery", "?column?");
                    crate::ir::Rel::Project {
                        input: Box::new(rel),
                        exprs: vec![(id, right)],
                    }
                };
                if kind == SubLinkType::AllSublink {
                    return Err(SqlError::unsupported("ALL (subquery)"));
                }
                Ok(Expr::Subquery {
                    kind: SubqueryKind::Any {
                        arg: Box::new(left),
                        op: oid,
                    },
                    rel: Box::new(rel),
                    ty: SqlType::new(BOOL),
                    correlated,
                })
            }
            SubLinkType::ArraySublink => self.array_of(rel, correlated, s.location),
            _ => Err(SqlError::unsupported("this subquery form")),
        }
    }
}
