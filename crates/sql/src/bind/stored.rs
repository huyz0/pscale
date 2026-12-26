//! Queries that are stored: what the names in a view's query stand for, noted when the view is made
//! and looked up by number since (`storeQueryRules`, `recordDependencyOnExpr`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pg_query::protobuf::{RawStmt, node::Node as N};

use super::relation::{Relation, is_number};
use super::{Binder, OutputColumn, ScopeCol, Settings, inner};
use crate::catalog::{Catalog, StoodFor, TableDef, ViewColumn, ViewDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel, Value};
use crate::plan::generic::for_each_rel_expr;
use crate::plan::{Slot, literals};
use crate::qualified::qualified;
use crate::types::{REGCLASS, UNKNOWN};

/// The first id of a relation that a user made, as Postgres's `FirstNormalObjectId`.
const FIRST_ID: u32 = 16_384;

/// A part of a relation that a stored query needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Needed {
    /// The relation.
    Whole,
    /// The column at this place.
    Column(usize),
    /// The primary key: a query that groups by it reads the other columns.
    Key,
}

/// What a new view's query names.
#[derive(Debug, Default)]
pub(crate) struct Named {
    names: Vec<StoodFor>,
    needs: BTreeSet<(u32, Needed)>,
    /// The table and the place of each column of one.
    columns: BTreeMap<ColId, (u32, usize)>,
    /// Its strings that were read as a type.
    literals: Vec<Slot>,
}

/// The query of a new view.
#[derive(Clone, Debug, PartialEq)]
pub struct NewQuery {
    /// Its result's columns.
    pub columns: Vec<ViewColumn>,
    /// What its names stand for.
    pub stood_for: Vec<StoodFor>,
    /// What it needs of which relation.
    pub needs: BTreeSet<(u32, Needed)>,
}

/// Binds the query of the `CREATE VIEW` that `raw`, a statement of `sql`, is; with the literals in it.
pub fn view_query(
    catalog: &dyn Catalog,
    settings: &Settings,
    sql: &str,
    raw: &RawStmt,
) -> SqlResult<(NewQuery, Vec<Slot>)> {
    let view = match raw.stmt.as_deref().and_then(inner) {
        Some(N::ViewStmt(v)) => v,
        _ => return Err(SqlError::internal("a view without its query")),
    };
    let Some(N::SelectStmt(query)) = view.query.as_deref().and_then(inner) else {
        return Err(SqlError::internal("a view of no query"));
    };
    let mut b = Binder::new(catalog, settings, sql);
    b.no_params = true;
    b.marks = true;
    b.named = Some(Box::default());
    let (mut rel, output) = b.select_stmt(query, false)?;
    if let Some(e) = b.pending.take() {
        return Err(e);
    }
    let mut writes = false;
    rel.walk(&mut |r| writes |= matches!(r, Rel::Write(..)));
    if writes {
        let e = "views must not contain data-modifying statements in WITH";
        return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
    }
    let mut wrong = None;
    for_each_rel_expr(&mut rel, &mut |e| {
        wrong = wrong.take().or(b.note_constants(e).err());
    });
    if let Some(e) = wrong {
        return Err(e);
    }
    for c in &output {
        b.may_be_stored(c)?;
    }
    let named = b.named.take().unwrap_or_default();
    let columns = output.into_iter().map(|c| ViewColumn {
        name: c.name.into(),
        ty: c.ty,
        default: None,
    });
    let query = NewQuery {
        columns: columns.collect(),
        stood_for: named.names,
        needs: named.needs,
    };
    Ok((query, named.literals))
}

/// What the columns of `view` are called, whatever its query calls them.
pub(super) fn own_columns(
    view: &ViewDef,
    mut output: Vec<OutputColumn>,
) -> SqlResult<Vec<OutputColumn>> {
    let same = |(o, c): (&OutputColumn, &ViewColumn)| {
        o.ty.oid == c.ty.oid && o.ty.typmod == c.ty.typmod && o.ty.oid != UNKNOWN
    };
    if output.len() != view.columns.len() || !output.iter().zip(&view.columns).all(same) {
        let e = format!("the query of view \"{}\" has other columns now", view.name);
        return Err(SqlError::internal(&e));
    }
    for (o, c) in output.iter_mut().zip(&view.columns) {
        o.name = c.name.to_string();
    }
    Ok(output)
}

/// `table` with the names that its columns `had`; those that it got since are hidden.
fn as_it_was(table: Arc<TableDef>, had: &[Arc<str>]) -> Arc<TableDef> {
    let then = |i: usize| had.get(i).cloned().unwrap_or_default();
    let same = |(i, c): (usize, &crate::catalog::ColumnDef)| c.is_hidden() || *c.name == *then(i);
    if table.columns.iter().enumerate().all(same) {
        return table;
    }
    let mut def = (*table).clone();
    for (i, c) in def.columns.iter_mut().enumerate() {
        if !c.is_hidden() {
            c.name = then(i);
        }
    }
    Arc::new(def)
}

/// The same for a view.
fn view_as_it_was(view: Arc<ViewDef>, had: &[Arc<str>]) -> Arc<ViewDef> {
    let then = |i: usize| had.get(i).cloned().unwrap_or_default();
    if { view.columns.iter().enumerate() }.all(|(i, c)| *c.name == *then(i)) {
        return view;
    }
    let mut def = (*view).clone();
    for (i, c) in def.columns.iter_mut().enumerate() {
        c.name = then(i);
    }
    Arc::new(def)
}

impl Binder<'_> {
    fn stored_name(&self, schema: &str, name: &str) -> Option<&StoodFor> {
        let mut all = self.stored.as_ref()?.stood_for.iter();
        all.find(|s| s.schema == schema && s.name == name)
    }

    /// The relation that this name stood for in the stored query that is bound.
    pub(super) fn stored_id(&self, schema: &str, name: &str) -> Option<u32> {
        self.stored_name(schema, name).map(|s| s.id)
    }

    /// The same, if it is a table or a view.
    pub(super) fn stood_for(&self, schema: &str, name: &str) -> Option<Relation> {
        let was = self.stored_name(schema, name)?;
        let table = self.catalog.table_by_id(was.id);
        let view = || self.catalog.view_by_id(was.id);
        table
            .map(|t| Relation::Table(as_it_was(t, &was.columns)))
            .or_else(|| Some(Relation::View(view_as_it_was(view()?, &was.columns))))
    }

    /// Which columns of `table` the stored query that is bound still counts, though they were dropped
    /// since.
    pub(super) fn gone(&self, schema: &str, name: &str, table: &TableDef) -> Vec<usize> {
        let Some(was) = self.stored_name(schema, name) else {
            return Vec::new();
        };
        let columns = was.columns.iter().zip(&table.columns).enumerate();
        let gone = columns.filter(|(_, (was, is))| !was.is_empty() && is.is_hidden());
        gone.map(|(i, _)| i).collect()
    }

    /// The columns of the stored query's `table` as they are now, `ids` being those of all.
    pub(super) fn table_now(&self, table: &TableDef, ids: &[ColId]) -> Option<Vec<ScopeCol>> {
        self.stored.as_ref()?;
        let now = self.catalog.table_by_id(table.id)?;
        let all = now.columns.iter().zip(ids).filter(|(c, _)| !c.is_hidden());
        let of = |(c, &id): (&crate::catalog::ColumnDef, &ColId)| (c.name.clone(), id, c.ty);
        let all = all.map(of);
        Some(
            all.map(|(name, id, ty)| ScopeCol { name, id, ty })
                .collect(),
        )
    }

    /// The same of a view, `output` being all that its query gives.
    pub(super) fn view_now(
        &self,
        view: &ViewDef,
        output: &[OutputColumn],
    ) -> Option<Vec<ScopeCol>> {
        self.stored.as_ref()?;
        let now = self.catalog.view_by_id(view.id)?;
        let all = now.columns.iter().zip(output);
        Some(
            all.map(|(c, o)| ScopeCol {
                name: Arc::clone(&c.name),
                id: o.id,
                ty: o.ty,
            })
            .collect(),
        )
    }

    /// What the columns of relation `of` are called now, by their places; one that is gone has no name.
    fn columns_now(&self, of: u32) -> Vec<Arc<str>> {
        if let Some(t) = self.catalog.table_by_id(of) {
            return t.columns.iter().map(|c| c.name.clone()).collect();
        }
        let view = self.catalog.view_by_id(of);
        let columns = view.iter().flat_map(|v| &v.columns);
        columns.map(|c| c.name.clone()).collect()
    }

    /// Notes that a new view's query reads field `name` of a row of relation `of`.
    pub(super) fn note_field(&mut self, of: u32, name: &str) {
        if self.named.is_none() || of < FIRST_ID {
            return;
        }
        let at = self.columns_now(of).iter().position(|n| **n == *name);
        if let (Some(at), Some(named)) = (at, &mut self.named) {
            named.needs.insert((of, Needed::Column(at)));
        }
    }

    /// The fields that a row of relation `of` had when the stored query was made, and what each is
    /// called now.
    pub(super) fn fields_then(&self, of: u32) -> Option<Vec<(Arc<str>, Arc<str>)>> {
        let was = self
            .stored
            .as_ref()?
            .stood_for
            .iter()
            .find(|s| s.id == of)?;
        let both = was.columns.iter().cloned().zip(self.columns_now(of));
        Some(
            both.filter(|(was, now)| !was.is_empty() && !now.is_empty())
                .collect(),
        )
    }

    /// Of each field that a row of relation `of` has now, its place among those that the stored query
    /// knew, if it did; and how many those were.
    pub(super) fn places_then(&self, of: u32) -> Option<(Vec<Option<usize>>, usize)> {
        let was = self.stored.as_ref()?;
        let was = &was.stood_for.iter().find(|s| s.id == of)?.columns;
        let mut known = 0;
        let mut places = Vec::new();
        for (i, now) in self.columns_now(of).iter().enumerate() {
            let at = was.get(i).is_some_and(|c| !c.is_empty()).then_some(known);
            known += usize::from(at.is_some());
            if !now.is_empty() {
                places.push(at);
            }
        }
        Some((places, known))
    }

    /// Notes what a name of a new view's query stands for.
    pub(super) fn note(&mut self, schema: &str, name: &str, of: &Relation) {
        let columns = match of {
            _ if self.named.is_none() => return,
            Relation::Table(t) => t.columns.iter().map(|c| Arc::clone(&c.name)).collect(),
            Relation::View(v) => v.columns.iter().map(|c| Arc::clone(&c.name)).collect(),
        };
        let id = match of {
            Relation::Table(t) => t.id,
            Relation::View(v) => v.id,
        };
        self.put_name(schema, name, id, columns);
    }

    /// The same for a relation of another kind.
    pub(super) fn note_id(&mut self, schema: &str, name: &str, id: u32) {
        self.put_name(schema, name, id, Vec::new());
    }

    fn put_name(&mut self, schema: &str, name: &str, id: u32, columns: Vec<Arc<str>>) {
        let Some(named) = self.named.as_mut().filter(|_| id >= FIRST_ID) else {
            return;
        };
        named.needs.insert((id, Needed::Whole));
        if !named
            .names
            .iter()
            .any(|s| (&*s.schema, &*s.name) == (schema, name))
        {
            named.names.push(StoodFor {
                schema: schema.to_string(),
                name: name.to_string(),
                id,
                columns,
            });
        }
    }

    /// Notes `e`, a string of a new view's query that was given a type: the bound query may have lost it,
    /// where it was equal to another.
    pub(super) fn note_literal(&mut self, e: &Expr) {
        if let Some(named) = &mut self.named {
            named.literals.extend(literals(&mut e.clone()));
        }
    }

    /// The columns `ids` are those of `table`, in a new view's query.
    pub(super) fn note_table(&mut self, table: &TableDef, ids: &[ColId]) {
        if let Some(named) = self.named.as_mut().filter(|_| table.id >= FIRST_ID) {
            let all = ids.iter().enumerate();
            named
                .columns
                .extend(all.map(|(i, id)| (*id, (table.id, i))));
        }
    }

    /// The query names the column `id`.
    #[inline]
    pub(super) fn note_column(&mut self, id: ColId) {
        if let Some(named) = &mut self.named
            && let Some((table, at)) = named.columns.get(&id)
        {
            named.needs.insert((*table, Needed::Column(*at)));
        }
    }

    /// The query groups by the primary key of `table` and reads a column beside it.
    pub(super) fn note_key(&mut self, table: u32) {
        if let Some(named) = self.named.as_mut().filter(|_| table >= FIRST_ID) {
            named.needs.insert((table, Needed::Key));
        }
    }

    /// Notes the relations that `e` gives as constants by their names: those are read when the view is
    /// made.
    fn note_constants(&mut self, e: &mut Expr) -> SqlResult<()> {
        if let Expr::Cast { arg, ty, .. } = e
            && ty.oid == REGCLASS
            && let Expr::Const {
                value: Value::Str(s),
                slot,
                ..
            } = &**arg
            && !is_number(s)
            && let Some(names) = qualified(s)
            && let [.., name] = &names[..]
        {
            let schema = names.iter().rev().nth(1).map_or("", String::as_str);
            let find = |s: &str| self.catalog.relation_id(s, name);
            let found = match schema {
                "" => {
                    let path = self.settings.search_path.iter().map(String::as_str);
                    std::iter::once("pg_catalog").chain(path).find_map(find)
                }
                s => find(s),
            };
            match found {
                Some(id) => self.note_id(schema, name, id),
                None => {
                    let e = format!("relation \"{s}\" does not exist");
                    let at = slot.and_then(|at| i32::try_from(at).ok()).unwrap_or(-1);
                    return Err(self.err_at(SqlState::UNDEFINED_TABLE, e, at));
                }
            }
        }
        for c in e.children_mut() {
            self.note_constants(c)?;
        }
        if let Expr::Subquery { rel, .. } = e {
            let mut wrong = None;
            for_each_rel_expr(rel, &mut |e| {
                wrong = wrong.take().or(self.note_constants(e).err());
            });
            return wrong.map_or(Ok(()), Err);
        }
        Ok(())
    }
}
