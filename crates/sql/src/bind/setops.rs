//! `UNION`, `INTERSECT` and `EXCEPT`: `transformSetOperationStmt`.
//!
//! A union is the rows of its members one after the other, grouped by all columns unless it is
//! `UNION ALL`. The other two group the same rows by all columns too, and count for each group
//! the rows that the left and the right side gave.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{IntoClause, LimitOption, Node, SelectStmt, SetOperation};

use super::target::Target;
use super::{Binder, Clause, OutputColumn, inner};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel, SortKey};
use crate::types::SqlType;

mod rows;

use rows::Kept;

/// Whether `s` is a set operation.
pub(super) fn is_set_operation(s: &SelectStmt) -> bool {
    s.op != SetOperation::SetopNone as i32 && s.op != SetOperation::Undefined as i32
}

/// The query whose columns name those of `s`.
pub(super) fn leftmost(mut s: &SelectStmt) -> &SelectStmt {
    while let Some(l) = s.larg.as_deref() {
        s = l;
    }
    s
}

/// The members of a union, while more may be added to them.
pub(super) struct Union {
    /// Whether equal rows are to be one.
    distinct: bool,
    members: Vec<Rel>,
    cols: Vec<(ColId, SqlType)>,
}

/// What gives the rows of a part of the tree.
pub(super) enum Rows {
    One(Rel),
    Union(Union),
}

/// A part of the tree, bound.
pub(super) struct Part {
    pub rows: Rows,
    pub cols: Vec<Column>,
}

/// One of its columns.
pub(super) struct Column {
    pub name: String,
    pub id: ColId,
    pub ty: SqlType,
    /// The literal or parameter without a type that it is.
    bare: Option<Expr>,
    /// Where it was written.
    pub at: i32,
}

impl Column {
    fn expr(&self) -> Expr {
        let (id, ty) = (self.id, self.ty);
        self.bare.clone().unwrap_or(Expr::Col { id, ty })
    }
}

/// How deep a set operation within another counts, of [`super::MAX_DEPTH`]. Postgres takes 2,600
/// of them, and 1,500 with a `LIMIT` of their own; each is several nodes of a plan. A union that
/// another takes in is none: Postgres takes 7,700 of those.
const LEVEL: u32 = 3;
const OWN_LEVEL: u32 = 5;
const SAME_LEVEL: u32 = 1;

const NOT_ALLOWED: &str = "is not allowed with UNION/INTERSECT/EXCEPT";

fn into_at(into: &IntoClause) -> i32 {
    into.rel.as_ref().map_or(-1, |r| r.location)
}

/// Whether `s` is a `SELECT INTO`.
pub(crate) fn has_into(s: &SelectStmt) -> bool {
    leftmost(s).into_clause.is_some()
}

/// Takes the `INTO` out of `s`.
pub(crate) fn take_into(s: &mut SelectStmt) -> Option<Box<IntoClause>> {
    match &mut s.larg {
        Some(left) => take_into(left),
        None => s.into_clause.take(),
    }
}

impl Binder<'_> {
    /// Binds a set operation at the current query level.
    pub(super) fn set_operation(&mut self, s: &SelectStmt) -> SqlResult<(Rel, Vec<OutputColumn>)> {
        self.no_into(s)?;
        self.no_locks(s)?;
        self.scope().level.refuses = Some("UNION/INTERSECT/EXCEPT");
        self.with_clause(s.with_clause.as_ref())?;
        let mut part = self.both_sides(s)?;
        let mut rel = self.seal(part.rows, &mut part.cols);
        let output: Vec<OutputColumn> = part
            .cols
            .iter()
            .map(|c| OutputColumn {
                name: c.name.clone(),
                ty: c.ty,
                id: c.id,
            })
            .collect();
        let keys = self.order_of_set(&s.sort_clause, &output)?;
        if !keys.is_empty() {
            rel = Rel::Sort {
                input: Box::new(rel),
                keys: keys.clone(),
            };
        }
        self.clause = Clause::Offset;
        let offset = self.limit_arg(s.limit_offset.as_deref(), "OFFSET")?;
        self.clause = Clause::Limit;
        let limit = self.limit_arg(s.limit_count.as_deref(), "LIMIT")?;
        self.clause = Clause::Other;
        if s.limit_option == LimitOption::WithTies as i32 {
            self.refuse_later("FETCH ... WITH TIES");
        }
        self.draw_set(&keys, &output, offset.as_ref(), limit.as_ref());
        if limit.is_some() || offset.is_some() {
            rel = Rel::Limit {
                input: Box::new(rel),
                limit,
                offset,
            };
        }
        self.bare.clear();
        self.written = part.cols.iter().map(|c| c.at).collect();
        Ok((rel, output))
    }

    /// Refuses an `INTO` in a query that is not a statement of its own: one that is makes a table, and is
    /// no query.
    pub(super) fn no_into(&self, s: &SelectStmt) -> SqlResult<()> {
        let Some(into) = &leftmost(s).into_clause else {
            return Ok(());
        };
        Err(self.err_at(
            SqlState::SYNTAX_ERROR,
            "SELECT ... INTO is not allowed here",
            into_at(into),
        ))
    }

    fn no_locks(&self, s: &SelectStmt) -> SqlResult<()> {
        match s.locking_clause.first().and_then(inner) {
            Some(N::LockingClause(l)) => Err(SqlError::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                format!("{} {NOT_ALLOWED}", super::locks::lock_name(l.strength)),
            )),
            _ => Ok(()),
        }
    }

    /// `ORDER BY` of a set operation: names and positions of its columns only.
    fn order_of_set(&mut self, list: &[Node], output: &[OutputColumn]) -> SqlResult<Vec<SortKey>> {
        if list.is_empty() {
            return Ok(Vec::new());
        }
        let mut targets: Vec<Target> = output
            .iter()
            .map(|c| Target {
                expr: Expr::Col { id: c.id, ty: c.ty },
                name: c.name.clone(),
                junk: false,
                window: None,
                agg: None,
                source: None,
            })
            .collect();
        // They are seen by expressions too, so that one is refused for what it is.
        let item = super::Item {
            join: true,
            ..item(None, output)
        };
        self.scope().items.push(item);
        self.clause = Clause::OrderBy;
        let order = self.sort_clause(list, &mut targets);
        self.scope().items.pop();
        let order = order?;
        if let Some(k) = order.iter().find(|k| k.0 >= output.len()) {
            return Err(self
                .err_at(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    "invalid UNION/INTERSECT/EXCEPT ORDER BY clause",
                    k.3,
                )
                .with_detail(
                    "Only result column names can be used, not expressions or functions.",
                )
                .with_hint(
                    "Add the expression/function to every SELECT, or move the UNION into a FROM clause.",
                ));
        }
        let key = |(i, descending, nulls_first, _): (usize, bool, bool, i32)| SortKey {
            expr: targets[i].expr.clone(),
            descending,
            nulls_first,
        };
        Ok(order.into_iter().map(key).collect())
    }

    /// What `bind` gives, `by` levels deeper in the statement.
    pub(super) fn deeper<T>(
        &mut self,
        by: u32,
        bind: impl FnOnce(&mut Self) -> SqlResult<T>,
    ) -> SqlResult<T> {
        self.depth += by;
        let bound = match self.depth > super::MAX_DEPTH {
            true => Err(SqlError::stack_depth()),
            false => bind(self),
        };
        self.depth -= by;
        bound
    }

    /// `transformSetOperationTree` of a side of `of`.
    pub(super) fn part(&mut self, s: &SelectStmt, of: &SelectStmt) -> SqlResult<Part> {
        if let Some(into) = &s.into_clause {
            return Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                "INTO is only allowed on first SELECT of UNION/INTERSECT/EXCEPT",
                into_at(into),
            ));
        }
        self.no_locks(s)?;
        let own_clauses = !s.sort_clause.is_empty()
            || s.limit_offset.is_some()
            || s.limit_count.is_some()
            || s.with_clause.is_some();
        if is_set_operation(s) && !own_clauses {
            let union = SetOperation::SetopUnion as i32;
            let level = match s.op == union && of.op == union && (s.all || !of.all) {
                true => SAME_LEVEL,
                false => LEVEL,
            };
            return self.deeper(level, |b| b.both_sides(s));
        }
        let saved = std::mem::replace(&mut self.clause, Clause::Other);
        self.scopes.push(super::Scope::default());
        let sets = self.set_calls.len();
        let bound = self.deeper(OWN_LEVEL, |b| b.select_stmt(s, true));
        self.set_calls.truncate(sets);
        self.scopes.pop();
        self.clause = saved;
        let (rel, output) = bound?;
        self.draw_side();
        // Messages about an unknown column know of it.
        let hidden = &mut self.scope().hidden;
        let name = format!("*SELECT* {}", hidden.len() + 1);
        hidden.push((item(Some(name), &output), false));
        let (mut untyped, at) = (
            std::mem::take(&mut self.bare),
            std::mem::take(&mut self.written),
        );
        let column = |(k, c): (usize, OutputColumn)| {
            let bare = untyped.iter().position(|(i, _)| *i == k);
            let bare = bare.map(|i| untyped.swap_remove(i).1);
            Column {
                name: c.name,
                id: c.id,
                ty: bare.as_ref().map_or(c.ty, Expr::ty),
                bare,
                at: at.get(k).copied().unwrap_or(-1),
            }
        };
        Ok(Part {
            rows: Rows::One(rel),
            cols: output.into_iter().enumerate().map(column).collect(),
        })
    }

    /// The set operation `s` itself, whose own clauses the caller sees to.
    fn both_sides(&mut self, s: &SelectStmt) -> SqlResult<Part> {
        let empty = SelectStmt::default();
        let left = self.part(s.larg.as_deref().unwrap_or(&empty), s)?;
        let right = self.part(s.rarg.as_deref().unwrap_or(&empty), s)?;
        self.draw_both(s);
        let (left, right, mut cols) = self.matched(s, left, right)?;
        let rows = match SetOperation::try_from(s.op) {
            Ok(op @ (SetOperation::SetopIntersect | SetOperation::SetopExcept)) => {
                let kept = Kept {
                    except: op == SetOperation::SetopExcept,
                    all: s.all,
                };
                Rows::One(self.kept(left, right, &mut cols, &kept)?)
            }
            _ => Rows::Union(self.union(left, right, &mut cols, !s.all)),
        };
        Ok(Part { rows, cols })
    }

    /// The sides of `s` with columns of the same types, which are told.
    pub(super) fn matched(
        &mut self,
        s: &SelectStmt,
        mut left: Part,
        mut right: Part,
    ) -> SqlResult<(Part, Part, Vec<Column>)> {
        let op = SetOperation::try_from(s.op).unwrap_or(SetOperation::SetopUnion);
        let what = match op {
            SetOperation::SetopIntersect => "INTERSECT",
            SetOperation::SetopExcept => "EXCEPT",
            _ => "UNION",
        };
        if left.cols.len() != right.cols.len() {
            let at = right.cols.iter().map(|c| c.at).find(|at| *at >= 0);
            return Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                format!("each {what} query must have the same number of columns"),
                at.unwrap_or(-1),
            ));
        }
        let grouped = op != SetOperation::SetopUnion || !s.all;
        let mut cols = Vec::with_capacity(left.cols.len());
        let (mut to_left, mut to_right) = (Vec::new(), Vec::new());
        for (l, r) in left.cols.iter().zip(&right.cols) {
            let sides = [l.expr(), r.expr()];
            let ty = self.common_type(&sides, &[l.at, r.at], what)?;
            let at = if l.ty.oid != ty.oid && r.ty.oid == ty.oid {
                r.at
            } else {
                l.at
            };
            let [le, re] = sides;
            let mut cast = |c: &Column, e: Expr| -> SqlResult<Option<Expr>> {
                if c.ty.oid == ty.oid {
                    return Ok(None);
                }
                Ok(self.coerce_all(vec![e], ty, &[c.at], what)?.pop())
            };
            to_left.push(cast(l, le)?);
            to_right.push(cast(r, re)?);
            if grouped {
                self.compared(ty, at)?;
            }
            cols.push(Column {
                name: l.name.clone(),
                id: 0,
                ty,
                bare: None,
                at,
            });
        }
        for (right_side, all, to) in [
            (false, &left.cols, &to_left),
            (true, &right.cols, &to_right),
        ] {
            for (k, (c, to)) in all.iter().zip(to).enumerate() {
                if let (Some(_), Some(to)) = (&c.bare, to) {
                    self.draw_bare(right_side, k, to);
                }
            }
        }
        self.cast(&mut left, to_left);
        self.cast(&mut right, to_right);
        Ok((left, right, cols))
    }
}

/// The columns of `output` as an item of `FROM` that no name reaches.
fn item(name: Option<String>, output: &[OutputColumn]) -> super::Item {
    let cols = output.iter().map(|c| super::ScopeCol {
        name: c.name.as_str().into(),
        id: c.id,
        ty: c.ty,
    });
    super::Item {
        name,
        table: None,
        schema: None,
        table_schema: None,
        cols: cols.collect(),
        rel_visible: false,
        scalar: false,
        cols_visible: true,
        join: false,
        whole: super::Whole::default(),
    }
}
