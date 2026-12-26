//! `MERGE` (`transformMergeStmt`), as an `UPDATE` each of whose rows says what is done with it.
//!
//! Its source is the target joined with the rows of `USING`: with an outer join where a `WHEN` is about
//! rows of either side that have no partner. A number beside each row says which `WHEN` it falls under,
//! and the new value of each column goes by that number.

mod number;

use std::collections::BTreeSet;
use std::sync::Arc;

use pg_query::protobuf::{MergeMatchKind, MergeStmt, MergeWhenClause};
use pscale_exec::plan::Action;

use number::{New, Rows, When, by_number, case, column, is_null, is_one, whens, words};

use super::route::{Does, Sets};
use super::update::Assigned;
use super::written::Written;
use super::{Binder, Clause, Statement, location};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel, Value};
use crate::types::{BOOL, INT4, SqlType};

/// What the rows of a `MERGE`'s source say.
#[derive(Clone, Debug, PartialEq)]
pub struct Merge {
    /// The column of the source with the place in `actions` of what is done with a row; null for
    /// nothing.
    pub action: ColId,
    /// What each `WHEN` does that does something.
    pub actions: Vec<Action>,
    /// The columns that those set which update.
    pub updates: Vec<usize>,
    /// A column of the source that is null in a row without one of `USING`, if there may be such.
    pub from: Option<ColId>,
}

impl Binder<'_> {
    /// `MERGE`.
    pub(crate) fn merge(&mut self, s: &MergeStmt) -> SqlResult<Statement> {
        self.scopes.push(super::Scope::default());
        if s.with_clause.as_ref().is_some_and(|w| w.recursive) {
            let e = "WITH RECURSIVE is not supported for MERGE statement";
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
        }
        self.with_clause(s.with_clause.as_ref())?;
        let whens = whens(s)?;
        let actions: Vec<Action> = whens.iter().filter_map(|w| Some(w.does?.1)).collect();
        let sets = actions.iter().any(|a| *a != Action::Delete);
        let to = self.target(
            s.relation.as_ref(),
            Does::Merge(actions.first().copied(), sets),
        )?;
        // What is behind `USING` cannot read the target.
        let mut item = to.item(&to.ids);
        item.rel_visible = false;
        self.scope().items = vec![item];
        let from = self.bind_from(
            s.source_relation
                .as_deref()
                .map_or(&[], std::slice::from_ref),
        )?;
        let from = from.ok_or_else(|| SqlError::new(SqlState::SYNTAX_ERROR, "missing source"))?;
        let mut items = std::mem::take(&mut self.scope().items);
        items.remove(0);
        if items.last().and_then(|i| i.name.as_deref()) == Some(&to.alias) {
            let e = format!("name \"{}\" specified more than once", to.alias);
            return Err(SqlError::new(SqlState::DUPLICATE_ALIAS, e)
                .with_detail("The name is used both as MERGE target table and data source."));
        }
        let target = to.item(&to.ids);
        self.scope().items = { items.iter().cloned() }.chain([target.clone()]).collect();
        self.clause = Clause::JoinOn;
        let mut on = match s.join_condition.as_deref() {
            Some(on) => {
                let e = self.expr(on)?;
                Some(self.coerce_boolean(e, "JOIN/ON", location(on))?)
            }
            None => None,
        };
        self.clause = Clause::Other;
        // For rows with which nothing is done none are made.
        let has = |kind| whens.iter().any(|w| w.kind == kind && w.does.is_some());
        let alone = has(MergeMatchKind::MergeWhenNotMatchedBySource);
        let kind = match (alone, has(MergeMatchKind::MergeWhenNotMatchedByTarget)) {
            (true, true) => JoinKind::Full,
            (true, false) => JoinKind::Left,
            // Of a row that is there nothing is asked but that it is.
            (false, true) if !asks_of_both(&whens) => JoinKind::Anti,
            (false, true) => JoinKind::Right,
            (false, false) => JoinKind::Inner,
        };
        let action = self.new_col("", "");
        let mark = alone.then(|| self.new_col("", ""));

        // RETURNING sees the new row, or the one that was deleted.
        let row = self.row_of(&to.shown, &to.alias);
        for item in items.iter_mut().filter(|_| alone) {
            item.whole.nullable = true;
            item.whole.mark = item.whole.mark.or(mark);
        }
        self.scope().items = items.iter().cloned().chain([to.item(&row)]).collect();
        let level = self.scopes.len() - 1;
        self.merge_action = Some((level, words(action, &actions)));
        let returning = self.returning(&s.returning_list);
        self.merge_action = None;
        let mut returning = returning?;

        let (mut news, mut updates, mut set) = (Vec::new(), Vec::new(), Vec::new());
        let mut rows: [Rows; 3] = Default::default();
        for w in &whens {
            // A name of the side that is not there is known, but cannot be read.
            let scope = self.scope();
            scope.items.clear();
            scope.hidden.clear();
            let both = w.kind == MergeMatchKind::MergeWhenMatched;
            let by_source = w.kind == MergeMatchKind::MergeWhenNotMatchedBySource;
            let last = items.len().saturating_sub(1);
            for (i, item) in items.iter().enumerate() {
                match both || !by_source || i < last {
                    true => scope.items.push(item.clone()),
                    false => scope.hidden.push((item.clone(), false)),
                }
            }
            match both || by_source {
                true => scope.items.push(target.clone()),
                false => scope.hidden.push((target.clone(), false)),
            }
            let cond = self.when(w)?;
            let of_kind = match (both, by_source) {
                (true, _) => &mut rows[0],
                (_, true) => &mut rows[1],
                _ => &mut rows[2],
            };
            of_kind.0.push((cond, w.does.map(|(n, _)| n)));
            match w.does {
                Some((number, Action::Insert)) => {
                    let row = self.insert_row(&to, w.clause)?;
                    set.push((number, Some(row), None));
                }
                Some((number, Action::Update)) => {
                    let of = (&*to.shown, &to.ids[..], &*to.alias);
                    let assigned = self.assignments(of, &w.clause.target_list)?;
                    set.push((number, None, Some(assigned)));
                }
                _ => {}
            }
        }
        self.scope().hidden.clear();
        // All that is wrong with the statement itself has been told.
        if let Some(route) = &to.route {
            let of = |(_, row, set): &(usize, Option<InsertRow>, Option<Assigned>)| match (row, set)
            {
                (Some(row), _) => (true, row.sets.clone()),
                (_, Some(set)) => {
                    let one = |&(column, part): &(usize, bool)| Sets {
                        column,
                        part,
                        only_default: false,
                    };
                    (false, set.sets.iter().map(one).collect())
                }
                _ => (false, Vec::new()),
            };
            if let Some(e) = route.refuses(set.iter().map(of).collect()) {
                return Ok(self.refused(e));
            }
            let conds = rows.iter_mut().flat_map(|r| &mut r.0);
            let conds = conds.filter_map(|(c, _)| c.as_mut());
            route.put((&to.ids, &route.ids), conds.chain(&mut on))?;
        }
        for (number, row, assigned) in set {
            let values = match (row, assigned) {
                (Some(row), _) => self.inserts(&to, row)?,
                (_, Some(mut set)) => {
                    if let Some(route) = &to.route {
                        let all = set.all.iter_mut().map(|(_, e)| e);
                        route.put((&to.ids, &route.ids), all)?;
                        set.all = route.assigned(set.all)?;
                        // What a view's column has by default is a value to the table's.
                        set.given = set.all.iter().map(|(c, _)| *c).collect();
                    }
                    self.set_given(to.table().0, set.given.into_iter());
                    updates.extend(set.all.iter().map(|(c, _)| *c));
                    set.all
                }
                _ => Vec::new(),
            };
            news.push(New { number, values });
        }
        updates.sort_unstable();
        updates.dedup();
        let (table, cols) = to.table();
        let row = match &to.route {
            Some(route) => {
                let new = self.row_of(&route.table, &to.alias);
                let all = returning.iter_mut().map(|(_, e)| e);
                route.put((&row, &new), all)?;
                new
            }
            None => row,
        };

        let source = to.route.as_ref().and_then(|r| r.condition(None));
        let to_rows = (table, cols, source);
        let (source, number, cols) = match kind {
            JoinKind::Anti => {
                let columns = self.row_of(table, &to.alias);
                let (source, number) = without(to_rows, &columns, from, on, rows);
                (source, number, columns)
            }
            _ => {
                let (source, number) = joined(kind, to_rows, (from, mark), on, rows)?;
                (source, number, cols.to_vec())
            }
        };
        let always = match number {
            Expr::Const {
                value: Value::Int(n),
                ..
            } => usize::try_from(n).ok(),
            _ => None,
        };
        let mut source = beside(source, action, number);
        let numbers: Vec<usize> = news.iter().map(|n| n.number).collect();
        let assignments = news.iter().flat_map(|n| &n.values).map(|(c, _)| *c);
        let assignments: BTreeSet<usize> = assignments.collect();
        let assignments = assignments.into_iter().map(|c| {
            let of = news.iter_mut().map(|n| {
                let at = n.values.iter().position(|(at, _)| *at == c);
                (n.number, at.map(|at| n.values.swap_remove(at).1))
            });
            let old = column(cols[c], table.columns[c].ty);
            (c, by_number((action, always), of.collect(), old))
        });
        let mut assignments: Vec<(usize, Expr)> = assignments.collect();

        let exprs = assignments.iter_mut().map(|(_, e)| e);
        let exprs = exprs.chain(returning.iter_mut().map(|(_, e)| e)).collect();
        self.with_over(vec![&mut source], exprs);
        self.scopes.pop();
        let (check, options) = self.tests(&to, &row)?;
        // A row that is deleted breaks nothing.
        let check = check.map(|e| {
            let ty = e.ty();
            case(vec![(is_one(action, &numbers), e)], None, ty)
        });
        Ok(Statement::Update {
            table: Arc::clone(table),
            source,
            cols,
            assignments,
            returning,
            row,
            check: check.filter(|_| !numbers.is_empty()),
            options,
            merge: Some(Merge {
                action,
                actions,
                updates,
                from: mark,
            }),
        })
    }

    /// The condition of a `WHEN`.
    fn when(&mut self, w: &When<'_>) -> SqlResult<Option<Expr>> {
        let Some(cond) = w.clause.condition.as_deref() else {
            return Ok(None);
        };
        self.clause = Clause::MergeWhen;
        let e = self.expr(cond)?;
        let e = self.coerce_boolean(e, "WHEN", location(cond))?;
        self.clause = Clause::Other;
        Ok(Some(e))
    }

    /// `INSERT` of a `WHEN`: one row, by the columns that the statement names.
    fn insert_row(&mut self, to: &Written, clause: &MergeWhenClause) -> SqlResult<InsertRow> {
        let table = &to.shown;
        let (columns, explicit) = self.insert_columns(table, &clause.target_list)?;
        self.clause = Clause::SingleValues;
        let of = (&**table, &columns[..], explicit);
        let sets = self.set_calls.len();
        // Without values all are defaults.
        let row = match clause.values.is_empty() {
            true => Vec::new(),
            false => self.value_row(&clause.values, of, &mut None)?,
        };
        self.clause = Clause::Other;
        let written = { columns.iter().zip(&row) }
            .map(|(to, e)| Sets {
                column: to.col,
                part: !to.part.is_empty(),
                only_default: e.is_none(),
            })
            .collect();
        if row.iter().flatten().any(Expr::gives_rows) {
            let at = self.set_calls.get(sets).copied().unwrap_or(-1);
            let e = "set-valued function called in context that cannot accept a set";
            let e = self.err_at(SqlState::FEATURE_NOT_SUPPORTED, e, at);
            self.pending.get_or_insert(e);
        }
        let mut given: Vec<Option<Expr>> = vec![None; table.columns.len()];
        for (to, e) in columns.iter().zip(row) {
            if let Some(e) = e {
                super::dml::put(&mut given, table, to.col, e)?;
            }
        }
        Ok(InsertRow {
            given,
            sets: written,
            overriding: clause.r#override,
        })
    }

    /// The values that `row` gives the columns of the table that `to` writes.
    fn inserts(&mut self, to: &Written, row: InsertRow) -> SqlResult<Vec<(usize, Expr)>> {
        let given = match &to.route {
            Some(route) => route.row(self, row.given, &mut Vec::new())?,
            None => row.given,
        };
        let (table, _) = to.table();
        let which = (0..given.len()).filter(|i| given[*i].is_some());
        let taken = self.takes_given(table, which, row.overriding);
        let mut defaults = vec![None; table.columns.len()];
        let row = self.filled_row(table, given, taken, &mut defaults)?;
        let shown = |(c, _): &(usize, Expr)| !table.columns[*c].is_hidden();
        Ok(row.into_iter().enumerate().filter(shown).collect())
    }

    /// `MERGE_ACTION()` (`transformMergeSupportFunc`).
    pub(super) fn merge_action(&mut self, loc: i32) -> SqlResult<Expr> {
        let Some((level, e)) = self.merge_action.clone() else {
            return Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                "MERGE_ACTION() can only be used in the RETURNING list of a MERGE command",
                loc,
            ));
        };
        let within = self.scopes.iter_mut().skip(level + 1);
        within.for_each(|s| s.outer_ref = true);
        Ok(e)
    }
}

/// What a `WHEN` inserts.
struct InsertRow {
    /// By the columns of what the statement names.
    given: Vec<Option<Expr>>,
    sets: Vec<Sets>,
    overriding: i32,
}

/// `rel` with one more column.
fn beside(rel: Rel, id: ColId, e: Expr) -> Rel {
    let own = rel.output().into_iter();
    let mut exprs: Vec<_> = own.map(|(id, ty)| (id, column(id, ty))).collect();
    exprs.push((id, e));
    Rel::Project {
        input: Box::new(rel),
        exprs,
    }
}

/// Whether a `WHEN MATCHED` does something, or has a condition, which may fail.
fn asks_of_both(whens: &[When<'_>]) -> bool {
    let mut of_both = (whens.iter()).filter(|w| w.kind == MergeMatchKind::MergeWhenMatched);
    of_both.any(|w| w.does.is_some() || w.clause.condition.is_some())
}

/// The table that is written, its columns, and which of its rows are those of the view that is.
type To<'a> = (&'a Arc<TableDef>, &'a [ColId], Option<Expr>);

fn scan((table, cols, test): To<'_>) -> Box<Rel> {
    let rows = Rel::Scan {
        table: Arc::clone(table),
        cols: cols.to_vec(),
    };
    Box::new(match test {
        Some(pred) => Rel::Filter {
            input: Box::new(rows),
            pred,
        },
        None => rows,
    })
}

/// The rows of `from` that no row of the table goes with, beside nulls as the `columns` of one, and the
/// number of what is done with each.
fn without(
    to: To<'_>,
    columns: &[ColId],
    from: Rel,
    on: Option<Expr>,
    [_, _, by_target]: [Rows; 3],
) -> (Rel, Expr) {
    let null = |ty| Expr::Const {
        value: Value::Null,
        ty,
        slot: None,
    };
    let columns = columns.iter().zip(&to.0.columns);
    let columns = columns.map(|(id, c)| (*id, null(c.ty)));
    let own = from.output().into_iter();
    let exprs = columns.chain(own.map(|(id, ty)| (id, column(id, ty))));
    let exprs = exprs.collect();
    let rows = Rel::Join {
        kind: JoinKind::Anti,
        left: Box::new(from),
        right: scan(to),
        on,
    };
    let rows = Rel::Project {
        input: Box::new(rows),
        exprs,
    };
    (rows, by_target.number())
}

/// The rows of the table joined to those `from` `USING`, and the number of what is done with each. A
/// column `mark` is null where there is none of the latter.
fn joined(
    kind: JoinKind,
    to: To<'_>,
    (from, mark): (Rel, Option<ColId>),
    on: Option<Expr>,
    rows: [Rows; 3],
) -> SqlResult<(Rel, Expr)> {
    let [matched, by_source, by_target] = rows.map(Rows::number);
    let from = match mark {
        None => from,
        Some(mark) => beside(from, mark, super::record::known(true)),
    };
    let mut whens = Vec::new();
    if matches!(kind, JoinKind::Right | JoinKind::Full) {
        let mut columns = to.0.columns.iter().zip(to.1);
        let key = columns.find(|(c, _)| c.never_null());
        let (key, id) = key.ok_or_else(|| SqlError::internal("a table without a key"))?;
        whens.push((is_null(*id, key.ty), by_target));
    }
    if let Some(mark) = mark {
        whens.push((is_null(mark, SqlType::new(BOOL)), by_source));
    }
    let rows = Rel::Join {
        kind,
        left: scan(to),
        right: Box::new(from),
        on,
    };
    Ok((rows, case(whens, Some(matched), SqlType::new(INT4))))
}
