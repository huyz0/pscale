//! `transformCaseExpr` and `select_common_type` over bound expressions: `CASE`, and the
//! common type that `COALESCE`, `VALUES` and `USING` share.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CaseExpr, Node};

use super::record::null_of;
use super::{Binder, inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Form, Value};
use crate::resolve::{self, Ctx};
use crate::types::{self, Oid, SqlType, UNKNOWN};

impl Binder<'_> {
    /// Column names after an alias's column list, with Postgres's error when it has too many.
    pub(crate) fn alias_names(
        &self,
        base: Vec<std::sync::Arc<str>>,
        alias: Option<&pg_query::protobuf::Alias>,
        what: &str,
    ) -> SqlResult<Vec<std::sync::Arc<str>>> {
        let Some(a) = alias else { return Ok(base) };
        let given: Vec<&str> = a.colnames.iter().filter_map(string).collect();
        if given.len() > base.len() {
            // buildRelationAliases reports no position.
            return Err(crate::SqlError::new(
                SqlState::INVALID_COLUMN_REFERENCE,
                format!(
                    "{what} \"{}\" has {} columns available but {} columns specified",
                    a.aliasname,
                    base.len(),
                    given.len()
                ),
            ));
        }
        Ok(base
            .into_iter()
            .enumerate()
            .map(|(i, n)| match given.get(i) {
                // A column that is gone takes its alias with it.
                Some(g) if !n.is_empty() => std::sync::Arc::from(*g),
                _ => n,
            })
            .collect())
    }

    /// `transformCaseExpr`.
    pub(crate) fn case_expr(&mut self, c: &CaseExpr) -> SqlResult<Expr> {
        let sets = self.set_calls.len();
        let operand = match c.arg.as_deref() {
            Some(a) => {
                let e = self.expr(a)?;
                Some(self.case_operand(e, location(a))?)
            }
            None => None,
        };
        let mut conds = Vec::with_capacity(c.args.len());
        let mut results = Vec::with_capacity(c.args.len() + 1);
        let mut result_locs = Vec::with_capacity(c.args.len() + 1);
        let empty = Node::default();
        for w in &c.args {
            let Some(N::CaseWhen(w)) = inner(w) else {
                continue;
            };
            let when_node = w.expr.as_deref().unwrap_or(&empty);
            let cond = match &operand {
                Some(op) => {
                    let v = self.expr(when_node)?;
                    self.make_op("=", Some(op.clone()), v, w.location)?
                }
                None => self.expr(when_node)?,
            };
            // An operand that gives rows is refused below, not in each condition.
            let cond = if operand.as_ref().is_some_and(Expr::gives_rows) {
                cond
            } else {
                let at = operand.as_ref().map_or(location(when_node), |_| w.location);
                self.coerce_boolean(cond, "CASE/WHEN", at)?
            };
            conds.push(cond);
            let r = w.result.as_deref().unwrap_or(&empty);
            results.push(self.expr(r)?);
            result_locs.push(location(r));
        }
        let otherwise = match c.defresult.as_deref() {
            Some(d) => {
                result_locs.push(location(d));
                Some(self.expr(d)?)
            }
            None => None,
        };
        let form = match operand {
            Some(_) => Form::Simple,
            None => Form::Plain,
        };
        let operand = match operand {
            Some(op) if op.draws() => Some(once(&mut conds)?),
            _ => None,
        };
        // transformCaseExpr puts the ELSE first when it picks the common type.
        let has_else = otherwise.is_some();
        let mut all: Vec<Expr> = otherwise.into_iter().collect();
        all.extend(results);
        if has_else {
            result_locs.rotate_right(1);
        }
        let mut ty = self.common_type(&all, &result_locs, "CASE")?;
        if !has_else {
            // The null in its place has no modifier.
            // But the fields of a record are what they are.
            if ty.oid != types::RECORD {
                ty.typmod = -1;
            }
        }
        let mut coerced = self.coerce_all(all, ty, &result_locs, "CASE")?;
        let otherwise = if has_else {
            Some(Box::new(coerced.remove(0)))
        } else {
            None
        };
        self.no_sets_in(sets, "set-returning functions are not allowed in CASE")?;
        Ok(Expr::Case {
            operand,
            whens: conds.into_iter().zip(coerced).collect(),
            otherwise,
            ty,
            form,
        })
    }

    /// A CASE operand of type unknown is coerced to text first, as transformCaseExpr does.
    fn case_operand(&mut self, e: Expr, location: i32) -> SqlResult<Expr> {
        if e.ty().oid != UNKNOWN {
            return Ok(e);
        }
        self.coerce_implicit(e, SqlType::new(crate::types::TEXT), location)
    }

    /// `select_common_type` over bound expressions, `locs` their locations: a mismatch is
    /// reported at the first input whose category differs from the first known input's.
    pub(crate) fn common_type(
        &mut self,
        es: &[Expr],
        locs: &[i32],
        what: &str,
    ) -> SqlResult<SqlType> {
        let types: Vec<SqlType> = es.iter().map(Expr::ty).collect();
        self.common_rows(&types, what, locs)?;
        let given = types;
        let types: Vec<u32> = given.iter().map(|t| t.oid).collect();
        let oid = resolve::select_common_type(&types, what).map_err(|e| {
            let mut e = self.naming(e, &given);
            let known = |&(_, t): &(usize, &u32)| *t != crate::types::UNKNOWN;
            let mut ks = types.iter().enumerate().filter(known);
            let first = ks.next().map_or(0, |(_, t)| crate::types::category(*t));
            let at = ks
                .find(|(_, t)| crate::types::category(**t) != first)
                .and_then(|(i, _)| locs.get(i).copied())
                .unwrap_or(-1);
            e.position = crate::error::char_position(self.sql, at);
            e
        })?;
        // A single input keeps its modifier, as select_common_typmod does when all agree.
        let row = matches!(oid, crate::types::RECORD | crate::types::RECORDARRAY);
        // A null says nothing of a row's fields.
        let es: Vec<_> = es.iter().filter(|e| !row || e.ty().oid == oid).collect();
        let mods: Vec<i32> = es.iter().map(|e| e.ty().typmod).collect();
        let typmod =
            if es.iter().all(|e| e.ty().oid == oid) && mods.windows(2).all(|w| w[0] == w[1]) {
                mods.first().copied().unwrap_or(-1)
            } else {
                -1
            };
        Ok(SqlType::with_typmod(oid, typmod))
    }

    /// `coerce_to_common_type` for each.
    pub(crate) fn coerce_all(
        &mut self,
        es: Vec<Expr>,
        ty: SqlType,
        locations: &[i32],
        what: &str,
    ) -> SqlResult<Vec<Expr>> {
        let mut out = Vec::with_capacity(es.len());
        for (i, e) in es.into_iter().enumerate() {
            let loc = locations.get(i).copied().unwrap_or(-1);
            let from = e.ty();
            let c = self
                .coerce(e, SqlType::new(ty.oid), Ctx::Implicit, loc)?
                .ok_or_else(|| {
                    self.err_at(
                        SqlState::CANNOT_COERCE,
                        format!(
                            "{what} could not convert type {} to {}",
                            self.shown(from),
                            self.shown(ty)
                        ),
                        loc,
                    )
                })?;
            // Keep a shared modifier through the relabel.
            out.push(match c {
                Expr::Cast { arg, kind, .. } if ty.typmod >= 0 && arg.ty() == ty => {
                    let _ = kind;
                    *arg
                }
                Expr::Cast { arg, .. }
                    if ty.oid == types::RECORD
                        && matches!(
                            *arg,
                            Expr::Const {
                                value: Value::Null,
                                ..
                            }
                        ) =>
                {
                    null_of(ty)
                }
                other => other,
            });
        }
        Ok(out)
    }

    /// `buildMergedJoinVar`'s coercion of the side a `USING` column shows to the common type
    /// `ty`: `None` when it already has it, else a new column and its expression. A side that
    /// differs only in its modifier is relabelled, as Postgres does.
    pub(crate) fn merged_join_col(
        &mut self,
        shown: &super::ScopeCol,
        ty: crate::types::SqlType,
    ) -> SqlResult<Option<(crate::ir::ColId, Expr)>> {
        if shown.ty == ty {
            return Ok(None);
        }
        let e = self.as_merged(shown, ty)?;
        Ok(Some((self.name_merged(shown, &e), e)))
    }

    /// The merged column of a full join: the left's value or, where that is null, the right's.
    pub(crate) fn either_join_col(
        &mut self,
        [left, right]: [&super::ScopeCol; 2],
        ty: crate::types::SqlType,
    ) -> SqlResult<(crate::ir::ColId, Expr)> {
        let args = vec![self.as_merged(left, ty)?, self.as_merged(right, ty)?];
        let e = Expr::Coalesce { args, ty };
        Ok((self.name_merged(left, &e), e))
    }

    /// The column `c` as one of type `ty`.
    fn as_merged(&mut self, c: &super::ScopeCol, ty: crate::types::SqlType) -> SqlResult<Expr> {
        let from = Expr::Col { id: c.id, ty: c.ty };
        let mut e = self.coerce_implicit(from, ty, -1)?;
        if e.ty() != ty {
            e = Expr::Cast {
                arg: Box::new(e),
                ty,
                kind: crate::ir::CastKind::Relabel,
                form: Form::Plain,
            };
        }
        Ok(e)
    }

    fn name_merged(&mut self, shown: &super::ScopeCol, e: &Expr) -> crate::ir::ColId {
        // Messages name a merged column by the input column it reads, as Postgres finds that
        // column's Var inside the merged expression.
        let rel = self.names.get(shown.id).0.to_string();
        let id = self.new_col(&rel, &shown.name);
        self.merged.push((id, e.clone()));
        id
    }
}

/// `leftmost_loc`: the smaller of two locations, where -1 is none.
pub(crate) fn leftmost(a: i32, b: i32) -> i32 {
    if b < 0 || (a >= 0 && a < b) { a } else { b }
}

/// A parse-tree node's location, where it has one.
pub fn location(n: &Node) -> i32 {
    match inner(n) {
        Some(N::ColumnRef(c)) => c.location,
        Some(N::AConst(c)) => c.location,
        // exprLocation: an operator or test at its leftmost part, its operand included.
        Some(N::AExpr(e)) => leftmost(e.location, e.lexpr.as_deref().map_or(-1, location)),
        Some(N::FuncCall(f)) => f.location,
        // exprLocation: the leftmost of the cast and its argument.
        Some(N::TypeCast(t)) => leftmost(t.location, t.arg.as_deref().map_or(-1, location)),
        Some(N::ParamRef(p)) => p.location,
        Some(N::BoolExpr(b)) => leftmost(b.location, b.args.first().map_or(-1, location)),
        Some(N::SubLink(s)) => leftmost(s.location, s.testexpr.as_deref().map_or(-1, location)),
        Some(N::CaseExpr(c)) => c.location,
        Some(N::CoalesceExpr(c)) => c.location,
        Some(N::NullTest(t)) => leftmost(t.location, t.arg.as_deref().map_or(-1, location)),
        Some(N::BooleanTest(t)) => leftmost(t.location, t.arg.as_deref().map_or(-1, location)),
        Some(N::ResTarget(r)) => r.location,
        Some(N::RangeVar(r)) => r.location,
        // A sort key is placed at its expression, whatever operator it names.
        Some(N::SortBy(s)) => s.node.as_deref().map_or(-1, location),
        Some(N::MinMaxExpr(m)) => m.location,
        Some(N::SqlvalueFunction(f)) => f.location,
        Some(N::MergeSupportFunc(f)) => f.location,
        Some(N::SetToDefault(d)) => d.location,
        Some(N::AArrayExpr(a)) => a.location,
        Some(N::RowExpr(r)) => r.location,
        // A subscripted value is placed where the value is.
        Some(N::AIndirection(a)) => a.arg.as_deref().map_or(-1, location),
        _ => -1,
    }
}

/// The operand and the operator that every one of a CASE's comparisons shares, each comparison left
/// as the value it compares with: Postgres computes the operand once, whatever each `WHEN` makes
/// of it.
fn once(conds: &mut [Expr]) -> SqlResult<(Box<Expr>, Oid)> {
    let mut shared: Option<(Box<Expr>, Oid)> = None;
    for c in conds {
        let Expr::Op { oid, args, .. } = c else {
            return Err(SqlError::internal("a CASE compares with an operator"));
        };
        let (oid, value) = (*oid, args.pop());
        let (Some(value), Some(operand)) = (value, args.pop()) else {
            return Err(SqlError::internal("a comparison takes two operands"));
        };
        match &shared {
            None => shared = Some((Box::new(operand), oid)),
            Some((o, op)) if **o == operand && *op == oid => {}
            Some(_) => {
                return Err(SqlError::unsupported(
                    "CASE of a volatile function compared with several types",
                ));
            }
        }
        *c = value;
    }
    shared.ok_or_else(|| SqlError::internal("a CASE has a WHEN"))
}

#[cfg(test)]
mod tests {
    use pg_query::protobuf::Node;
    use pg_query::protobuf::node::Node as N;

    use super::{inner, location};

    fn select(sql: &str) -> pg_query::protobuf::SelectStmt {
        let stmts = crate::parse::parse(sql, true).expect("parses");
        match stmts[0].stmt.as_deref().and_then(inner) {
            Some(N::SelectStmt(s)) => (**s).clone(),
            other => panic!("{sql}: {other:?}"),
        }
    }

    fn first_value(sql: &str) -> Node {
        match select(sql).target_list[0].node.as_ref() {
            Some(N::ResTarget(r)) => r.val.as_deref().cloned().expect("value"),
            other => panic!("{sql}: {other:?}"),
        }
    }

    /// Each node at Postgres's exprLocation: its leftmost part, 0-based.
    #[test]
    fn nodes_are_placed_at_their_leftmost_part() {
        for (sql, at) in [
            ("select a", 7),
            ("select 1", 7),
            ("select a + 1", 7),
            ("select -a", 7),
            ("select abs(a)", 7),
            ("select a::int4", 7),
            ("select $1", 7),
            ("select a and b", 7),
            ("select not a", 7),
            ("select a in (select 1)", 7),
            ("select exists (select 1)", 7),
            ("select case when a then 1 end", 7),
            ("select coalesce(a, 1)", 7),
            ("select a is null", 7),
            ("select a is true", 7),
            ("select greatest(a, 1)", 7),
            ("select current_date", 7),
        ] {
            assert_eq!(location(&first_value(sql)), at, "{sql}");
        }
        let s = select("select x as y from t order by z desc");
        assert_eq!(location(&s.target_list[0]), 7);
        assert_eq!(location(&s.from_clause[0]), 19);
        assert_eq!(location(&s.sort_clause[0]), 30);
        let i = crate::parse::parse("insert into t (a) values (default)", true).expect("parses");
        let Some(N::InsertStmt(ins)) = i[0].stmt.as_deref().and_then(inner) else {
            panic!("insert");
        };
        let Some(N::SelectStmt(v)) = ins.select_stmt.as_deref().and_then(inner) else {
            panic!("values");
        };
        let Some(N::List(row)) = inner(&v.values_lists[0]) else {
            panic!("row");
        };
        assert_eq!(location(&row.items[0]), 26);
        assert_eq!(location(&Node::default()), -1);
    }
}
