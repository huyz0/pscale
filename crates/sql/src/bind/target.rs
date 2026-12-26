//! The select list and the clauses that name its entries: `transformTargetList`, `ORDER BY`,
//! `GROUP BY` (SQL92 and SQL99 rules), `LIMIT` and `OFFSET`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    AIndirection, Node, SortBy, SortByDir, SortByNulls, SqlValueFunctionOp as Op, a_const,
};

use std::sync::Arc;

use super::{Binder, inner, last_name, location, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::Expr;
use crate::types::{INT8, SqlType};

/// A select-list entry while binding.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub expr: Expr,
    pub name: String,
    /// Added for `ORDER BY` or `GROUP BY`, not returned.
    pub junk: bool,
    /// Where the select list's expression first calls a window function, if it does.
    pub window: Option<i32>,
    /// Where the select list's expression first calls an aggregate, if it does.
    pub agg: Option<i32>,
    /// The select-list entry it came from, a `*` giving several targets; `None` if added.
    pub source: Option<usize>,
}

impl Target {
    /// A column that the select list's entry `source` gives.
    fn plain(expr: Expr, name: &str, source: usize) -> Self {
        Self {
            expr,
            name: name.to_string(),
            junk: false,
            window: None,
            agg: None,
            source: Some(source),
        }
    }
}

/// The name `FigureColname` gives a function without parentheses.
fn value_function_name(op: i32) -> &'static str {
    match Op::try_from(op) {
        Ok(Op::SvfopCurrentDate) => "current_date",
        Ok(Op::SvfopCurrentTime | Op::SvfopCurrentTimeN) => "current_time",
        Ok(Op::SvfopCurrentTimestamp | Op::SvfopCurrentTimestampN) => "current_timestamp",
        Ok(Op::SvfopLocaltime | Op::SvfopLocaltimeN) => "localtime",
        Ok(Op::SvfopLocaltimestamp | Op::SvfopLocaltimestampN) => "localtimestamp",
        Ok(Op::SvfopCurrentRole) => "current_role",
        Ok(Op::SvfopCurrentUser) => "current_user",
        Ok(Op::SvfopUser) => "user",
        Ok(Op::SvfopSessionUser) => "session_user",
        Ok(Op::SvfopCurrentCatalog) => "current_catalog",
        Ok(Op::SvfopCurrentSchema) => "current_schema",
        _ => "?column?",
    }
}

/// `FigureColname`: a result column's name, and how strongly the expression suggests it.
/// Borrows from the tree: a chain of scalar subqueries asks once per level, so it must not
/// allocate.
pub(crate) fn figure_colname(n: &Node) -> (&str, u8) {
    let unnamed = ("?column?", 0);
    match inner(n) {
        Some(N::ColumnRef(c)) => c
            .fields
            .iter()
            .rev()
            .find_map(string)
            .map_or(unnamed, |s| (s, 2)),
        Some(N::FuncCall(f)) => (last_name(&f.funcname), 2),
        Some(N::AExpr(a)) if a.kind == pg_query::protobuf::AExprKind::AexprNullif as i32 => {
            ("nullif", 2)
        }
        Some(N::TypeCast(t)) => {
            let inner_name = t.arg.as_deref().map_or(unnamed, figure_colname);
            if inner_name.1 <= 1
                && let Some(tn) = &t.type_name
            {
                return (last_name(&tn.names), 1);
            }
            inner_name
        }
        Some(N::SubLink(s)) => match s.sub_link_type {
            1 => ("exists", 2),
            7 => ("array", 2),
            5 => match s.subselect.as_deref().and_then(inner) {
                Some(N::SelectStmt(sel))
                    if !super::setops::leftmost(sel).values_lists.is_empty() =>
                {
                    ("column1", 2)
                }
                Some(N::SelectStmt(sel)) => super::setops::leftmost(sel)
                    .target_list
                    .first()
                    .and_then(|t| match inner(t) {
                        Some(N::ResTarget(r)) if !r.name.is_empty() => Some((r.name.as_str(), 2)),
                        Some(N::ResTarget(r)) => {
                            r.val.as_deref().map(figure_colname).filter(|x| x.1 > 0)
                        }
                        _ => None,
                    })
                    .unwrap_or(unnamed),
                _ => unnamed,
            },
            _ => unnamed,
        },
        Some(N::CaseExpr(c)) => {
            let d = c.defresult.as_deref().map_or(unnamed, figure_colname);
            if d.1 <= 1 { ("case", 1) } else { d }
        }
        Some(N::CoalesceExpr(_)) => ("coalesce", 2),
        Some(N::MergeSupportFunc(_)) => ("merge_action", 2),
        Some(N::MinMaxExpr(m)) => (if m.op == 1 { "greatest" } else { "least" }, 2),
        Some(N::AArrayExpr(_)) => ("array", 2),
        Some(N::CollateClause(c)) => c.arg.as_deref().map_or(unnamed, figure_colname),
        // The last field's name, or what is subscripted.
        Some(N::AIndirection(a)) => match a.indirection.iter().rev().find_map(string) {
            Some(field) => (field, 2),
            None => a.arg.as_deref().map_or(unnamed, figure_colname),
        },
        Some(N::RowExpr(_)) => ("row", 2),
        Some(N::SqlvalueFunction(f)) => (value_function_name(f.op), 2),
        _ => unnamed,
    }
}

/// Equality as Postgres's `equal()` sees it: ignoring where literals were written.
pub(crate) fn same(a: &Expr, b: &Expr) -> bool {
    fn strip(e: &Expr) -> Expr {
        let mut e = e.clone();
        super::slots::strip_slots(&mut e);
        e
    }
    strip(a) == strip(b)
}

/// Every slot `e` holds, outside subqueries (whose literals `same` compares as well).
pub(super) fn slots_of(e: &Expr, out: &mut Vec<u32>) {
    if let Expr::Const { slot: Some(l), .. } = e {
        out.push(*l);
    }
    for c in e.children() {
        slots_of(c, out);
    }
}

fn ival(n: &Node) -> Option<i32> {
    match inner(n) {
        Some(N::AConst(c)) => match &c.val {
            Some(a_const::Val::Ival(i)) => Some(i.ival),
            _ => None,
        },
        _ => None,
    }
}

impl Binder<'_> {
    /// [`same`], pinning the literals of both when they match: the statement's meaning now
    /// rests on their values being equal, so a cached plan must not take other values for them.
    pub(crate) fn same(&self, a: &Expr, b: &Expr) -> bool {
        let m = same(a, b);
        if m && a != b {
            let mut p = self.pinned.borrow_mut();
            slots_of(a, &mut p);
            slots_of(b, &mut p);
        }
        m
    }

    /// `transformTargetList`, with `*` expanded.
    pub(crate) fn target_list(&mut self, list: &[Node]) -> SqlResult<Vec<Target>> {
        let mut out = Vec::with_capacity(list.len());
        for (source, n) in list.iter().enumerate() {
            let Some(N::ResTarget(r)) = inner(n) else {
                continue;
            };
            if let Some(star) = self.star(r.val.as_deref(), source)? {
                out.extend(star);
                continue;
            }
            let empty = Node::default();
            let val = r.val.as_deref().unwrap_or(&empty);
            let (calls, aggs) = (self.window_calls.len(), self.agg_calls.len());
            let expr = self.expr(val)?;
            let window = self.window_calls.get(calls).copied();
            let agg = self.agg_calls.get(aggs).copied();
            let name = if r.name.is_empty() {
                figure_colname(val).0.to_string()
            } else {
                r.name.clone()
            };
            out.push(Target {
                expr,
                name,
                junk: false,
                window,
                agg,
                source: Some(source),
            });
        }
        Ok(out)
    }

    /// `(f(..)).*` of a function that gives rows of several columns, as a field for each; `None`
    /// for anything else.
    fn fields_star(&mut self, a: &AIndirection, source: usize) -> SqlResult<Option<Vec<Target>>> {
        let (Some(N::AStar(_)), [_]) = (a.indirection.first().and_then(inner), &a.indirection[..])
        else {
            return Ok(None);
        };
        let field = |name: &str| AIndirection {
            arg: a.arg.clone(),
            indirection: vec![Node {
                node: Some(N::String(pg_query::protobuf::String { sval: name.into() })),
            }],
        };
        let calls = self.set_calls.len();
        self.reads_field = matches!(a.arg.as_deref().and_then(inner), Some(N::FuncCall(_)));
        let whole = match a.arg.as_deref() {
            Some(arg) => self.expr(arg)?,
            None => return Ok(None),
        };
        if let Some(all) = self.all_fields(&whole) {
            let one = |(name, expr): (Arc<str>, _)| Target::plain(expr, &name, source);
            return Ok(Some(all.into_iter().map(one).collect()));
        }
        self.set_calls.truncate(calls);
        let fields = super::sets::fields(&whole);
        if fields.is_empty() {
            return Ok(None);
        }
        let one = |(name, _): &(&str, _)| {
            let expr = self.indirection(&field(name))?;
            Ok(Target::plain(expr, name, source))
        };
        fields.iter().map(one).collect::<SqlResult<_>>().map(Some)
    }

    /// `*`, `t.*` or `(f(..)).*`, expanded; `None` for anything else.
    pub(crate) fn star(
        &mut self,
        val: Option<&Node>,
        source: usize,
    ) -> SqlResult<Option<Vec<Target>>> {
        if let Some(N::AIndirection(a)) = val.and_then(inner) {
            return self.fields_star(a, source);
        }
        let Some(N::ColumnRef(c)) = val.and_then(inner) else {
            return Ok(None);
        };
        if !matches!(c.fields.last().and_then(inner), Some(N::AStar(_))) {
            return Ok(None);
        }
        let qual: Vec<&str> = c.fields.iter().filter_map(string).collect();
        let cols: Vec<super::ScopeCol> = match qual.last() {
            None => {
                let scope = self.scope();
                if scope.items.is_empty() {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "SELECT * with no tables specified is not valid",
                        c.location,
                    ));
                }
                scope
                    .items
                    .iter()
                    .filter(|i| i.cols_visible)
                    .flat_map(|i| i.cols.iter().cloned())
                    .collect()
            }
            Some(t) => match self.named(t, c.location)? {
                Some(i) => i.cols.clone(),
                None => {
                    return Err(self.unresolved(None, Some(t), "", c.location));
                }
            },
        };
        cols.iter().for_each(|c| self.note_column(c.id));
        Ok(Some(
            cols.into_iter()
                .map(|c| Target::plain(Expr::Col { id: c.id, ty: c.ty }, &c.name, source))
                .collect(),
        ))
    }

    /// `findTargetlistEntrySQL92`'s first two cases: a position or an output name.
    pub(crate) fn sql92_target(
        &mut self,
        n: &Node,
        targets: &[Target],
        what: &str,
    ) -> SqlResult<Option<usize>> {
        if let Some(pos) = ival(n) {
            let visible: Vec<usize> = (0..targets.len()).filter(|&i| !targets[i].junk).collect();
            return match usize::try_from(pos)
                .ok()
                .and_then(|p| p.checked_sub(1))
                .and_then(|p| visible.get(p))
            {
                Some(&i) => Ok(Some(i)),
                None => Err(self.err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    format!("{what} position {pos} is not in select list"),
                    location(n),
                )),
            };
        }
        if let Some(N::AConst(c)) = inner(n) {
            let message = format!("non-integer constant in {what}");
            return Err(self.err_at(SqlState::SYNTAX_ERROR, message, c.location));
        }
        if let Some(N::ColumnRef(c)) = inner(n)
            && c.fields.len() == 1
            && let Some(name) = string(&c.fields[0])
        {
            // GROUP BY prefers an input column of that name (SQL99); ORDER BY an output one.
            // An item of `FROM` that the name alone stands for is no such column.
            let is_column =
                |i: &super::Item| i.cols_visible && i.cols.iter().any(|c| *c.name == *name);
            if what == "GROUP BY" && self.scope().items.iter().any(is_column) {
                return Ok(None);
            }
            let mut found: Option<usize> = None;
            for (i, t) in targets.iter().enumerate().filter(|(_, t)| !t.junk) {
                if t.name == name {
                    match found {
                        Some(f) if !self.same(&targets[f].expr, &t.expr) => {
                            return Err(self.err_at(
                                SqlState::AMBIGUOUS_COLUMN,
                                format!("{what} \"{name}\" is ambiguous"),
                                c.location,
                            ));
                        }
                        Some(_) => {}
                        None => found = Some(i),
                    }
                }
            }
            return Ok(found);
        }
        Ok(None)
    }

    /// The target index for an expression, adding a junk entry when it is not listed.
    pub(crate) fn target_for(
        &mut self,
        n: &Node,
        targets: &mut Vec<Target>,
        what: &str,
    ) -> SqlResult<usize> {
        if let Some(i) = self.sql92_target(n, targets, what)? {
            return Ok(i);
        }
        let e = self.expr(n)?;
        let e = self.resolve_unknown_as_text(e);
        if let Some(i) = targets.iter().position(|t| self.same(&t.expr, &e)) {
            return Ok(i);
        }
        targets.push(Target {
            expr: e,
            name: "?column?".to_string(),
            junk: true,
            window: None,
            agg: None,
            source: None,
        });
        Ok(targets.len() - 1)
    }

    /// `ORDER BY`: `(target, descending, nulls_first, location)` per key.
    pub(crate) fn sort_clause(
        &mut self,
        list: &[Node],
        targets: &mut Vec<Target>,
    ) -> SqlResult<Vec<(usize, bool, bool, i32)>> {
        let mut out: Vec<(usize, bool, bool, i32)> = Vec::with_capacity(list.len());
        for n in list {
            let Some(N::SortBy(s)) = inner(n) else {
                continue;
            };
            let s: &SortBy = s;
            let empty = Node::default();
            let key = s.node.as_deref().unwrap_or(&empty);
            let i = self.target_for(key, targets, "ORDER BY")?;
            let (desc, nulls_first) = self.sort_order(s, targets[i].expr.ty())?;
            // A second key of one target sorts nothing (`targetIsInSortList`).
            if !out.iter().any(|k| k.0 == i) {
                out.push((i, desc, nulls_first, location(key)));
            }
        }
        Ok(out)
    }

    /// How `s` sorts its key, of type `ty`: whether descending, and whether nulls come first.
    pub(crate) fn sort_order(&mut self, s: &SortBy, ty: SqlType) -> SqlResult<(bool, bool)> {
        // By `<` or `>` it is as `ASC` or `DESC` where a type has these.
        let by: Vec<&str> = s.use_op.iter().filter_map(string).collect();
        let desc = match (s.sortby_dir == SortByDir::SortbyUsing as i32, &by[..]) {
            (false, _) => s.sortby_dir == SortByDir::SortbyDesc as i32,
            (true, [op @ ("<" | ">")] | ["pg_catalog", op @ ("<" | ">")])
                if self.ordered(ty, -1).is_ok() =>
            {
                *op == ">"
            }
            _ => return Err(SqlError::unsupported("ORDER BY USING another operator")),
        };
        self.ordered(ty, s.node.as_deref().map_or(-1, location))?;
        let nulls_first = match SortByNulls::try_from(s.sortby_nulls) {
            Ok(SortByNulls::SortbyNullsFirst) => true,
            Ok(SortByNulls::SortbyNullsLast) => false,
            _ => desc,
        };
        Ok((desc, nulls_first))
    }

    /// `GROUP BY`: the target indexes of the keys.
    pub(crate) fn group_clause(
        &mut self,
        list: &[Node],
        targets: &mut Vec<Target>,
    ) -> SqlResult<Vec<usize>> {
        let mut out: Vec<usize> = Vec::with_capacity(list.len());
        for n in list {
            if matches!(inner(n), Some(N::GroupingSet(_))) {
                return Err(SqlError::unsupported("GROUPING SETS, ROLLUP and CUBE"));
            }
            let i = self.target_for(n, targets, "GROUP BY")?;
            // checkTargetlistEntrySQL92: a target named by GROUP BY may not aggregate.
            let mut agg = false;
            targets[i]
                .expr
                .visit(&mut |e| agg |= matches!(e, Expr::Agg { .. }));
            if agg {
                // locate_agg_of_level: at the target's aggregate call.
                return Err(self.err_at(
                    SqlState::GROUPING_ERROR,
                    "aggregate functions are not allowed in GROUP BY",
                    targets[i].agg.unwrap_or(location(n)),
                ));
            }
            if let Some(at) = targets[i].window {
                return Err(self.err_at(
                    SqlState::WINDOWING_ERROR,
                    "window functions are not allowed in GROUP BY",
                    at,
                ));
            }
            self.compared(targets[i].expr.ty(), location(n))?;
            if !out.contains(&i) {
                out.push(i);
            }
        }
        Ok(out)
    }

    /// `transformLimitClause`.
    pub(crate) fn limit_arg(&mut self, n: Option<&Node>, what: &str) -> SqlResult<Option<Expr>> {
        let Some(n) = n else { return Ok(None) };
        let e = self.expr(n)?;
        // transformLimitClause coerces first, then refuses variables.
        let e = self.coerce_to(e, SqlType::new(INT8), what, location(n))?;
        self.no_variables(&e, what, location(n))?;
        Ok(Some(e))
    }

    /// `checkExprIsVarFree`: fails if `e`, the argument of `what`, reads a column.
    pub(super) fn no_variables(&mut self, e: &Expr, what: &str, loc: i32) -> SqlResult<()> {
        if !e.is_constant() || matches!(e, Expr::Subquery { .. }) {
            // Only this query level's columns (contain_vars_of_level 0): an outer one is a
            // parameter of the subquery.
            let local: Vec<_> = self
                .scope()
                .items
                .iter()
                .flat_map(|i| i.cols.iter().map(|c| c.id))
                .collect();
            let mut has_col = false;
            e.visit(&mut |x| has_col |= matches!(x, Expr::Col { id, .. } if local.contains(id)));
            if has_col {
                return Err(self.err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    format!("argument of {what} must not contain variables"),
                    loc,
                ));
            }
        }
        Ok(())
    }
}
