//! What a statement writes through a view (`rewriteTargetView`): the names in it are the view's, the
//! rows are of the table below.

use std::cell::Cell;
use std::sync::Arc;

use super::assign::after;
use super::relation::Relation;
use super::sets::unreachable_rows;
use super::through::{Values, Why};
use super::written::Written;
use super::{Binder, Statement};
use crate::catalog::{CheckOption, TableDef, ViewDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr};
use pscale_exec::plan::Action;

/// How many nodes the views may add to a statement's expressions, all together.
const MOST_ADDED: usize = 1 << 17;

/// What writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Does {
    Insert,
    Update,
    Delete,
    /// `MERGE`: the first thing that it does, if anything, and whether any of it gives rows values.
    Merge(Option<Action>, bool),
}

/// One view that is written through.
struct Layer {
    /// It as a table.
    table: Arc<TableDef>,
    /// What stands for its columns in what is above it, and what they are.
    values: Values,
    /// The column below that each of its columns is.
    base: Vec<Result<usize, Why>>,
}

/// The condition of a view with `WITH CHECK OPTION`, or of one below it, if it has any.
struct Tested {
    view: String,
    pred: Option<Expr>,
    cascaded: bool,
}

/// How the rows of a view are written to a table.
pub(super) struct Route {
    does: Does,
    /// The views, the outermost first.
    layers: Vec<Layer>,
    /// The table, or the view that it ends at.
    pub(super) table: Arc<TableDef>,
    /// The outermost view's columns, in what the layers say.
    outer: Vec<ColId>,
    /// The table's columns, in the expressions.
    pub(super) ids: Vec<ColId>,
    /// How many nodes may still be added.
    room: Cell<usize>,
    /// The conditions of the views: those before the statement's own, and those behind it.
    before: Vec<Expr>,
    behind: Vec<Expr>,
    /// In the order in which they are tested.
    options: Vec<Tested>,
    /// Why there is no way.
    stop: Option<SqlError>,
}

/// A column that is given a value.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sets {
    pub(super) column: usize,
    /// Whether only a part of it is.
    pub(super) part: bool,
    /// `DEFAULT` in a single row, which is nothing where the column has none.
    pub(super) only_default: bool,
}

impl Does {
    /// `error_view_not_updatable`.
    fn refused(self, view: &str, why: Why) -> SqlError {
        let action = match self {
            Does::Insert => Action::Insert,
            Does::Update => Action::Update,
            Does::Delete => Action::Delete,
            Does::Merge(Some(first), _) => first,
            Does::Merge(None, _) => {
                return SqlError::unsupported("MERGE that does nothing to such a view");
            }
        };
        let (does, doing, event) = match action {
            Action::Insert => ("insert into", "inserting into", "INSERT"),
            Action::Update => ("update", "updating", "UPDATE"),
            Action::Delete => ("delete from", "deleting from", "DELETE"),
        };
        let e = format!("cannot {does} view \"{view}\"");
        let hint = match self {
            Does::Merge(..) => format!(
                "To enable {doing} the view using MERGE, provide an INSTEAD OF {event} trigger."
            ),
            _ => format!(
                "To enable {doing} the view, provide an INSTEAD OF {event} trigger or an \
                 unconditional ON {event} DO INSTEAD rule."
            ),
        };
        SqlError::new(SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE, e)
            .with_detail(why)
            .with_hint(hint)
    }
}

/// Refuses to write to a table of the system's, as for anybody but a superuser.
pub(super) fn permission(table: &TableDef) -> SqlResult<()> {
    match &*table.schema {
        "pg_catalog" | "information_schema" => {
            let e = format!("permission denied for table {}", table.name);
            Err(SqlError::new(SqlState(*b"42501"), e))
        }
        _ => Ok(()),
    }
}

/// `values`, one of each of `ids`.
fn values_of(ids: &[ColId], values: impl IntoIterator<Item = Expr>) -> Values {
    ids.iter().copied().zip(values).collect()
}

/// The columns `to` of `table` for `ids`.
fn columns_of(ids: &[ColId], to: &[ColId], table: &TableDef) -> Values {
    let columns = to.iter().zip(&table.columns);
    values_of(ids, columns.map(|(id, c)| Expr::Col { id: *id, ty: c.ty }))
}

/// Puts `values` into `e`, as far as there is `room`.
fn put(e: &mut Expr, values: &Values, room: &Cell<usize>) -> SqlResult<()> {
    let mut left = room.get();
    if !e.put_within(&|id| Ok(values.get(&id)), &mut left) {
        let e = "the expressions of a statement through views get too long";
        return Err(SqlError::new(SqlState::PROGRAM_LIMIT_EXCEEDED, e));
    }
    room.set(left);
    Ok(())
}

impl Route {
    /// The error of two values for the column that the `n`th view has below it at `at`.
    fn twice(&self, n: usize, at: usize) -> SqlError {
        let below = self.layers.get(n + 1).map_or(&self.table, |l| &l.table);
        let e = format!(
            "multiple assignments to same column \"{}\"",
            below.columns[at].name
        );
        SqlError::new(SqlState::SYNTAX_ERROR, e)
    }

    /// Why nothing can be written to the view's columns, if so: `all` is what each of the statement's
    /// writes sets, and whether it inserts.
    pub(super) fn refuses(&self, mut all: Vec<(bool, Vec<Sets>)>) -> Option<SqlError> {
        for (n, layer) in self.layers.iter().enumerate() {
            let columns = &layer.table.columns;
            for (_, sets) in all.iter_mut().filter(|(inserts, _)| *inserts) {
                for (column, c) in columns.iter().enumerate() {
                    let given = |s: &Sets| s.column == column && !s.only_default;
                    if c.default.is_some() && !sets.iter().any(given) {
                        sets.push(Sets {
                            column,
                            part: false,
                            only_default: false,
                        });
                    }
                }
            }
            let bad = |s: &Sets| Some((s.column, layer.base[s.column].err()?));
            let sets = all.iter().flat_map(|(_, sets)| sets);
            if let Some((at, why)) = sets.filter_map(bad).min_by_key(|b| b.0) {
                let does = match self.does {
                    Does::Insert => "insert into",
                    Does::Merge(..) => "merge into",
                    _ => "update",
                };
                let (column, view) = (&columns[at].name, &layer.table.name);
                let e = format!("cannot {does} column \"{column}\" of view \"{view}\"");
                let e = SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e);
                return Some(e.with_detail(why));
            }
            for (_, sets) in &mut all {
                for s in &mut *sets {
                    s.column = layer.base[s.column].unwrap_or_default();
                }
                let given: Vec<&Sets> = sets.iter().filter(|s| !s.only_default).collect();
                let twice = given.iter().enumerate().find(|(i, s)| {
                    let same = |b: &&Sets| b.column == s.column && !(b.part && s.part);
                    given[..*i].iter().any(same)
                });
                if let Some((_, s)) = twice {
                    return Some(self.twice(n, s.column));
                }
            }
        }
        self.stop.clone()
    }

    /// The values that a row of the table has of `row`, one of the outermost view.
    pub(super) fn row(
        &self,
        b: &mut Binder<'_>,
        mut row: Vec<Option<Expr>>,
        defaults: &mut Vec<Vec<Option<Expr>>>,
    ) -> SqlResult<Vec<Option<Expr>>> {
        defaults.resize_with(self.layers.len(), Vec::new);
        for (n, (layer, defaults)) in self.layers.iter().zip(defaults).enumerate() {
            let below = self.layers.get(n + 1).map_or(&self.table, |l| &l.table);
            defaults.resize(row.len(), None);
            let mut next: Vec<Option<Expr>> = vec![None; below.columns.len()];
            for (at, value) in row.into_iter().enumerate() {
                let value = match (value, &defaults[at]) {
                    (Some(e), _) => e,
                    (None, Some(e)) => e.clone(),
                    (None, None) if layer.table.columns[at].default.is_none() => continue,
                    (None, None) => {
                        let e = b.default_value(&layer.table, at)?;
                        defaults[at].insert(e).clone()
                    }
                };
                let to = layer.base[at].map_err(SqlError::internal)?;
                next[to] = Some(match next[to].take() {
                    Some(prior) => after(prior, value, &below.columns[to].name)?,
                    None => value,
                });
            }
            row = next;
        }
        Ok(row)
    }

    /// What `set` of the outermost view's columns is of the table's.
    pub(super) fn assigned(&self, mut set: Vec<(usize, Expr)>) -> SqlResult<Vec<(usize, Expr)>> {
        for (n, layer) in self.layers.iter().enumerate() {
            let below = self.layers.get(n + 1).map_or(&self.table, |l| &l.table);
            let mut next: Vec<(usize, Expr)> = Vec::with_capacity(set.len());
            for (at, e) in set {
                let to = layer.base[at].map_err(SqlError::internal)?;
                match next.iter_mut().find(|(c, _)| *c == to) {
                    Some((_, prior)) => {
                        let first = std::mem::replace(prior, Expr::And(Vec::new()));
                        *prior = after(first, e, &below.columns[to].name)?;
                    }
                    None => next.push((to, e)),
                }
            }
            set = next;
        }
        Ok(set)
    }

    /// `pred`, the statement's condition, and those of the views.
    pub(super) fn condition(&self, pred: Option<Expr>) -> Option<Expr> {
        let before = self.before.iter().cloned();
        let mut all: Vec<Expr> = before
            .chain(pred)
            .chain(self.behind.iter().cloned())
            .collect();
        match all.len() {
            0 | 1 => all.pop(),
            _ => Some(Expr::And(all)),
        }
    }

    /// Puts into each of `all`, over the view's columns `ids`, what those are of the table's, `base`. Only
    /// what is read is put there, since what columns are can double with each view.
    pub(super) fn put<'a>(
        &self,
        (ids, base): (&[ColId], &[ColId]),
        all: impl Iterator<Item = &'a mut Expr>,
    ) -> SqlResult<()> {
        let shown = self.layers.first().map_or(&self.table, |l| &l.table);
        let first = columns_of(ids, &self.outer, shown);
        let last = columns_of(&self.ids, base, &self.table);
        for e in all {
            put(e, &first, &self.room)?;
            for l in &self.layers {
                put(e, &l.values, &self.room)?;
            }
            put(e, &last, &self.room)?;
        }
        Ok(())
    }

    /// The conditions that a new row whose columns are `row` has to pass, each with its view.
    pub(super) fn options(&self, row: &[ColId]) -> SqlResult<Vec<(String, Expr)>> {
        let own = columns_of(&self.ids, row, &self.table);
        let all = self.options.iter().filter_map(|o| {
            let mut pred = o.pred.clone()?;
            Some(put(&mut pred, &own, &self.room).map(|()| (o.view.clone(), pred)))
        });
        all.collect()
    }
}

impl Binder<'_> {
    /// How a statement that `does` something to the rows of `view`, which is `table` as one, gets to a
    /// table.
    pub(super) fn route(
        &mut self,
        view: &Arc<ViewDef>,
        table: &Arc<TableDef>,
        does: Does,
    ) -> SqlResult<Route> {
        let ids = self.row_of(table, &table.name);
        let mut route = Route {
            does,
            layers: Vec::new(),
            room: Cell::new(MOST_ADDED),
            outer: ids.clone(),
            table: Arc::clone(table),
            ids,
            before: Vec::new(),
            behind: Vec::new(),
            options: Vec::new(),
            stop: None,
        };
        let (mut next, mut met) = (Arc::clone(view), Vec::new());
        let sets = !matches!(does, Does::Delete | Does::Merge(_, false));
        loop {
            if met.contains(&next.id) {
                route.stop = Some(super::relation::recursion(&next.name));
                return Ok(route);
            }
            met.push(next.id);
            let simple = match self.simple_view(&next, sets)? {
                Ok(simple) => simple,
                Err(why) => {
                    route.stop = Some(does.refused(&next.name, why));
                    return Ok(route);
                }
            };
            route.through(
                &next,
                &simple.bases(),
                (simple.ids, simple.columns, simple.pred),
            )?;
            next = match simple.over {
                Relation::View(v) => {
                    route.table = Arc::new(v.as_table());
                    v
                }
                Relation::Table(t) => {
                    route.stop = permission(&t).err();
                    route.table = t;
                    return Ok(route);
                }
            };
        }
    }

    /// What a new row with the columns `row` is tested for, as [`Statement::Insert`] has it.
    pub(super) fn tests(
        &mut self,
        to: &Written,
        row: &[ColId],
    ) -> SqlResult<(Option<Expr>, Vec<String>)> {
        let options = to.route.as_ref().map(|r| r.options(row)).transpose()?;
        let (views, options) = options.unwrap_or_default().into_iter().unzip();
        Ok((self.checks(to.table().0, row, options)?, views))
    }

    /// What stands for a statement that is refused with `e` once all else that is wrong with it is told.
    pub(super) fn refused(&mut self, e: SqlError) -> Statement {
        self.pending.get_or_insert(e);
        Statement::Select {
            rel: unreachable_rows(),
            output: Vec::new(),
        }
    }
}

impl Route {
    /// Goes on through `view`, at which it is.
    fn through(
        &mut self,
        view: &ViewDef,
        base: &[Result<usize, Why>],
        (ids, columns, pred): (Vec<ColId>, Vec<Expr>, Option<Expr>),
    ) -> SqlResult<()> {
        let own = values_of(&self.ids, columns);
        let options = self.options.iter_mut().filter_map(|o| o.pred.as_mut());
        let all = { self.before.iter_mut() }
            .chain(&mut self.behind)
            .chain(options);
        for e in all {
            put(e, &own, &self.room)?;
        }
        self.ids = ids;
        self.layers.push(Layer {
            table: Arc::clone(&self.table),
            base: base.to_vec(),
            values: own,
        });
        if self.does != Does::Insert
            && let Some(pred) = &pred
        {
            match view.options.barrier {
                Some(true) => self.before.insert(0, pred.clone()),
                _ => self.behind.push(pred.clone()),
            }
        }
        let forced = self.options.first().is_some_and(|o| o.cascaded);
        let cascaded = forced || view.options.check == Some(CheckOption::Cascaded);
        if cascaded || view.options.check.is_some() && pred.is_some() {
            let option = Tested {
                view: view.name.clone(),
                pred,
                cascaded,
            };
            self.options.insert(0, option);
        }
        Ok(())
    }
}

impl SqlError {
    /// The error of `WITH CHECK OPTION` for a view that nothing is written through.
    pub fn no_check_option(why: &str) -> SqlError {
        let e = "WITH CHECK OPTION is supported only on automatically updatable views";
        SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e).with_hint(why)
    }
}
