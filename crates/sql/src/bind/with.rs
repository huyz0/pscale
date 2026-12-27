//! `WITH`: `transformWithClause`, and where the planner then finds each of its queries.

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CommonTableExpr, CteMaterialize, RangeVar, SelectStmt, WithClause};

use super::{Binder, Clause, Item, OutputColumn, ScopeCol, Statement, inner, keep_only, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Common, Expr, Rel};
use crate::types::{
    BIT, MONEY, SqlType, TEXT, TSQUERY, TSVECTOR, UNKNOWN, VARBIT, VECTOR, element_type,
    type_name_with_typmod,
};

mod copy;
mod form;

/// A query of a `WITH`, once its columns are known.
#[derive(Debug)]
pub(crate) struct WithItem {
    name: String,
    /// What a [`Rel::Common`] names it by.
    id: u32,
    /// What one within the query itself does, if it is recursive, and whether it is a `UNION`.
    work: Option<(u32, bool)>,
    names: Vec<Arc<str>>,
    /// The columns of its rows, or, while its step is bound, of those of the step before.
    cols: Vec<(ColId, SqlType)>,
    /// The query, or the start and the step; nothing while they are bound.
    defs: Vec<Rel>,
    /// The references to it, those within itself aside.
    refs: usize,
    /// `MATERIALIZED` or `NOT MATERIALIZED`.
    asked: CteMaterialize,
    /// Whether it runs once, whatever refers to it.
    once: bool,
    /// Whether it is a write, which runs even if nothing refers to it.
    write: bool,
    /// Whether it reads a query around the statement that has it.
    outside: bool,
    /// How many queries may come to stand within one another in it.
    level: u32,
}

/// One that would stand in as many others is not put in its place but kept: a plan as deep as a
/// chain of queries is long would be too deep.
const MAX_LEVEL: u32 = 500;

/// How deep a query within another counts, of [`super::MAX_DEPTH`].
const DEPTH: u32 = 5;

impl Binder<'_> {
    /// Binds the queries of a `WITH`, which the current scope then has.
    pub(super) fn with_clause(&mut self, with: Option<&WithClause>) -> SqlResult<()> {
        let Some(with) = with else {
            return Ok(());
        };
        let all: Vec<_> = with.ctes.iter().filter_map(form::named).collect();
        for (i, c) in all.iter().enumerate() {
            if let Some(again) = all[i + 1..].iter().find(|o| o.ctename == c.ctename) {
                return Err(self.err_at(
                    SqlState::DUPLICATE_ALIAS,
                    format!("WITH query name \"{}\" specified more than once", c.ctename),
                    again.location,
                ));
            }
        }
        let order = match with.recursive {
            true => self.with_order(&all)?,
            false => {
                self.scope().later = all.iter().map(|c| c.ctename.clone()).collect();
                all.into_iter().map(|c| (c, false)).collect()
            }
        };
        for (c, recursive) in order {
            let query = c.ctequery.as_deref().and_then(inner);
            if !matches!(query, Some(N::SelectStmt(_))) && self.scopes.len() > 1 {
                return Err(self.err_at(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    "WITH clause containing a data-modifying statement must be at the top level",
                    c.location,
                ));
            }
            if c.search_clause.is_some() || c.cycle_clause.is_some() {
                return Err(SqlError::unsupported("SEARCH and CYCLE"));
            }
            let level = std::mem::take(&mut self.with_level);
            let clause = std::mem::replace(&mut self.clause, Clause::Other);
            let sets = self.set_calls.len();
            self.scopes.push(super::Scope::default());
            let bound = self.deeper(DEPTH, |b| match query {
                Some(N::SelectStmt(s)) if recursive => b.recursive_query(c, s),
                Some(N::SelectStmt(s)) => b.with_query(c, s),
                Some(N::InsertStmt(s)) => b.insert(s).and_then(|w| b.with_write(c, w)),
                Some(N::UpdateStmt(s)) => b.update(s).and_then(|w| b.with_write(c, w)),
                Some(N::DeleteStmt(s)) => b.delete(s).and_then(|w| b.with_write(c, w)),
                Some(N::MergeStmt(s)) => b.merge(s).and_then(|w| b.with_write(c, w)),
                _ => Err(SqlError::unsupported("this query in WITH")),
            });
            let scope = self.scopes.pop().unwrap_or_default();
            self.set_calls.truncate(sets);
            self.clause = clause;
            let mut item = bound?;
            self.draw_with(c);
            item.outside = scope.outer_ref;
            item.once |= self.with_level >= MAX_LEVEL || item.defs.iter().any(Rel::draws);
            item.level = if item.once { 0 } else { self.with_level + 1 };
            self.with_level = level;
            let scope = self.scope();
            if recursive {
                // As its step saw it.
                scope.with.pop();
            }
            scope.later.retain(|n| *n != item.name);
            scope.with.push(item);
        }
        Ok(())
    }

    fn item(&mut self, c: &CommonTableExpr) -> WithItem {
        WithItem {
            name: c.ctename.clone(),
            id: self.new_with(),
            work: None,
            names: Vec::new(),
            cols: Vec::new(),
            defs: Vec::new(),
            refs: 0,
            asked: CteMaterialize::try_from(c.ctematerialized).unwrap_or(CteMaterialize::Default),
            write: false,
            outside: false,
            once: c.ctematerialized == CteMaterialize::Always as i32,
            level: 0,
        }
    }

    fn new_with(&mut self) -> u32 {
        self.next_with += 1;
        self.next_with
    }

    fn with_query(&mut self, c: &CommonTableExpr, s: &SelectStmt) -> SqlResult<WithItem> {
        let (rel, output) = self.select_stmt(s, false)?;
        let mut item = self.item(c);
        item.names = self.with_names(c, output.iter().map(|c| &*c.name))?;
        item.cols = output.iter().map(|c| (c.id, c.ty)).collect();
        item.defs = vec![only(rel, &item.cols)];
        Ok(item)
    }

    /// A write, which runs once whatever refers to its rows.
    fn with_write(&mut self, c: &CommonTableExpr, stmt: Statement) -> SqlResult<WithItem> {
        let mut item = self.item(c);
        item.once = true;
        item.write = true;
        let own = stmt.returning().iter().map(|(c, _)| &*c.name);
        item.names = self.with_names(c, own)?;
        item.cols = stmt.returned();
        item.defs
            .push(Rel::Write(Box::new(stmt), c.ctename.as_str().into()));
        Ok(item)
    }

    /// A query that reads itself, which [`Binder::with_order`] found to be a `UNION`.
    fn recursive_query(&mut self, c: &CommonTableExpr, s: &SelectStmt) -> SqlResult<WithItem> {
        self.no_into(s)?;
        self.with_clause(s.with_clause.as_ref())?;
        let empty = SelectStmt::default();
        let left = self.part(s.larg.as_deref().unwrap_or(&empty), s)?;
        let mut item = self.item(c);
        let work = self.new_with();
        item.work = Some((work, !s.all));
        item.once = true;
        // The start alone says what the columns are (`analyzeCTETargetList`).
        item.names = self.with_names(c, left.cols.iter().map(|c| &*c.name))?;
        for l in &left.cols {
            let ty = match l.ty.oid {
                UNKNOWN => SqlType::new(TEXT),
                _ => l.ty,
            };
            let id = self.new_col(&c.ctename, &l.name);
            item.cols.push((id, ty));
        }
        let seen = WithItem {
            name: item.name.clone(),
            id: work,
            names: item.names.clone(),
            cols: item.cols.clone(),
            defs: Vec::new(),
            ..item
        };
        let written: Vec<i32> = left.cols.iter().map(|c| c.at).collect();
        let around = self.scopes.len() - 2;
        self.scopes[around].with.push(seen);
        let right = self.part(s.rarg.as_deref().unwrap_or(&empty), s)?;
        self.draw_both(s);
        let (left, right, cols) = self.matched(s, left, right)?;
        self.draw_set(&[], &[], None, None);
        self.draw_over(s);
        for (i, ((c, (_, fixed)), at)) in cols.iter().zip(&item.cols).zip(written).enumerate() {
            if c.ty != *fixed {
                let message = format!(
                    "recursive query \"{}\" column {} has type {} in non-recursive term but type {} overall",
                    item.name,
                    i + 1,
                    type_name_with_typmod(*fixed),
                    type_name_with_typmod(c.ty)
                );
                return Err(self
                    .err_at(SqlState::DATATYPE_MISMATCH, message, at)
                    .with_hint("Cast the output of the non-recursive term to the correct type."));
            }
        }
        // `generate_recursion_path`.
        if !s.all && cols.iter().any(|c| !is_hashable(c.ty)) {
            let e = "could not implement recursive UNION";
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
                .with_detail("All column datatypes must be hashable."));
        }
        for mut side in [left, right] {
            let rel = self.seal(side.rows, &mut side.cols);
            let cols: Vec<_> = side.cols.iter().map(|c| (c.id, c.ty)).collect();
            item.defs.push(only(rel, &cols));
            if item.defs.len() == 1 {
                item.cols = cols;
            }
        }
        // Its own `WITH` goes before the start, which is planned first.
        self.with_over(item.defs.iter_mut().collect(), Vec::new());
        Ok(item)
    }

    /// The names of the columns: those that `c` gives, then their own.
    fn with_names<'n>(
        &self,
        c: &CommonTableExpr,
        own: impl Iterator<Item = &'n str>,
    ) -> SqlResult<Vec<Arc<str>>> {
        let mut names: Vec<Arc<str>> = own.map(Arc::from).collect();
        let given: Vec<&str> = c.aliascolnames.iter().filter_map(string).collect();
        if given.len() > names.len() {
            return Err(self.err_at(
                SqlState::INVALID_COLUMN_REFERENCE,
                format!(
                    "WITH query \"{}\" has {} columns available but {} columns specified",
                    c.ctename,
                    names.len(),
                    given.len()
                ),
                c.location,
            ));
        }
        for (n, given) in names.iter_mut().zip(given) {
            *n = Arc::from(given);
        }
        Ok(names)
    }

    /// The query of a `WITH` that `r` names, if it names one.
    pub(super) fn with_reference(&mut self, r: &RangeVar) -> SqlResult<Option<(Rel, Vec<Item>)>> {
        if !r.schemaname.is_empty() {
            return Ok(None);
        }
        let mut all = self.scopes.iter_mut().enumerate().rev();
        let found = all.find_map(|(at, s)| {
            let named = s.with.iter_mut().find(|w| w.name == r.relname);
            named.map(|item| (at, item))
        });
        let Some((at, item)) = found else {
            return Ok(None);
        };
        if item.write && item.cols.is_empty() {
            let e = format!(
                "WITH query \"{}\" does not have a RETURNING clause",
                item.name
            );
            return Err(self.err_at(SqlState::FEATURE_NOT_SUPPORTED, e, r.location));
        }
        let step = item.defs.is_empty();
        item.refs += usize::from(!step);
        self.with_level = self.with_level.max(item.level);
        let (id, names, from) = (item.id, item.names.clone(), item.cols.clone());
        if item.outside {
            // What it reads is read where it is put.
            let inner = self.scopes.iter_mut().skip(at + 1);
            inner.for_each(|s| s.outer_ref = true);
        }
        self.scope().reads_step |= step;
        let alias = r.alias.as_ref().map_or(&r.relname, |a| &a.aliasname);
        let names = self.alias_names(names, r.alias.as_ref(), "table")?;
        let mut cols = Vec::with_capacity(names.len());
        for (name, (_, ty)) in names.into_iter().zip(&from) {
            let id = self.new_col(alias, &name);
            cols.push(ScopeCol { name, id, ty: *ty });
        }
        if let Some(first) = cols.first() {
            self.names.refer(first.id, &r.relname);
        }
        self.entry(Some(alias), super::locks::Kind::With);
        let rel = Rel::Common(Common {
            id,
            cols: cols.iter().map(|c| (c.id, c.ty)).collect(),
            from: from.iter().map(|(id, _)| *id).collect(),
            rows: 0.0,
            most: 0.0,
        });
        let item = Item {
            name: Some(alias.clone()),
            table: Some(r.relname.clone()),
            schema: None,
            table_schema: None,
            cols,
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
            whole: super::Whole::default(),
        };
        Ok(Some((rel, vec![item])))
    }

    /// Whether `name` is that of a query of a `WITH` that comes later (`isFutureCTE`).
    pub(super) fn is_later(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|s| s.later.iter().any(|n| n == name))
    }

    /// Puts the queries of the current scope's `WITH` where they are to run (`SS_process_ctes`):
    /// in the place of their one reference in `rels` and `exprs`, or above the first of `rels`,
    /// for all to read.
    pub(super) fn with_over(&mut self, mut rels: Vec<&mut Rel>, mut exprs: Vec<&mut Expr>) {
        let items = std::mem::take(&mut self.scope().with);
        // From the last, which none reads but the statement itself.
        let mut kept: Vec<WithItem> = Vec::new();
        for item in items.into_iter().rev().filter(|i| i.refs > 0 || i.write) {
            let itself = item.refs > 1 && self.reads_a_step(&item.defs);
            let inline = match item.asked {
                _ if item.once || itself => false,
                CteMaterialize::Never => true,
                _ => item.refs == 1,
            };
            if !inline {
                kept.push(item);
                continue;
            }
            let mut copies = 0;
            let mut put = |cols: &[(ColId, SqlType)]| {
                let mut def = item.defs[0].clone();
                let mut from: Vec<ColId> = item.cols.iter().map(|(id, _)| *id).collect();
                // Another copy has columns of its own.
                if copies > 0 {
                    copy::renew(&mut def, &mut from, self);
                }
                copies += 1;
                let of = |(&(id, ty), &from): (&(ColId, SqlType), &ColId)| {
                    (id, Expr::Col { id: from, ty })
                };
                Rel::Project {
                    input: Box::new(def),
                    exprs: cols.iter().zip(&from).map(of).collect(),
                }
            };
            let inner = kept.iter_mut().flat_map(|k| &mut k.defs);
            for r in rels.iter_mut().map(|r| &mut **r).chain(inner) {
                copy::place(r, item.id, &mut put);
            }
            for e in &mut exprs {
                copy::place_in(e, item.id, &mut put);
            }
        }
        let Some(first) = rels.first_mut().filter(|_| !kept.is_empty()) else {
            return;
        };
        kept.reverse();
        let input = std::mem::replace(&mut **first, super::one_row());
        **first = Rel::With {
            queries: kept.iter().map(|k| (k.id, k.work)).collect(),
            defs: kept.into_iter().flat_map(|k| k.defs).collect(),
            input: Box::new(input),
        };
    }

    /// Whether `defs` read the rows of a recursion's last step (`contain_outer_selfref`).
    fn reads_a_step(&self, defs: &[Rel]) -> bool {
        let bound = self.scopes.iter().flat_map(|s| &s.with);
        let steps: Vec<u32> = bound.filter(|w| w.defs.is_empty()).map(|w| w.id).collect();
        !steps.is_empty()
            && defs
                .iter()
                .any(|d| d.reads_common(&|id| steps.contains(&id)))
    }
}

/// Whether Postgres has a hash operator class for `ty`.
fn is_hashable(ty: SqlType) -> bool {
    let not = [BIT, VARBIT, MONEY, TSVECTOR, TSQUERY, VECTOR];
    !not.contains(&element_type(ty.oid).unwrap_or(ty.oid))
}

/// The columns `cols` of `rel`.
fn only(rel: Rel, cols: &[(ColId, SqlType)]) -> Rel {
    let ids: Vec<ColId> = cols.iter().map(|(id, _)| *id).collect();
    keep_only(rel, &ids)
}

/// `output` over the `WITH` of the scope that made it.
pub(super) fn over(
    b: &mut Binder<'_>,
    (mut rel, output): (Rel, Vec<OutputColumn>),
) -> (Rel, Vec<OutputColumn>) {
    b.with_over(vec![&mut rel], Vec::new());
    (rel, output)
}
