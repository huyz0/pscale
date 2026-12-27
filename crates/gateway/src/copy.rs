//! `COPY`: rows of a table or a query to the client, and rows from the client into a table
//! (`copy.c`).

mod binary;
mod context;
mod fields;
mod from;
mod into;
mod lines;
mod out;

use std::sync::Arc;

use pscale_exec::func::quote_ident;
use pscale_sql::bind::{CopyFrom, Relation, relation};
use pscale_sql::plan::program::plan_copy;
use pscale_sql::utility::{Columns, Copied, Copy, CopyFormat, CopyOptions, Part, TableName};
use pscale_sql::{Catalog, SqlError, SqlState, TableDef, bind_simple};
use pscale_txn::LockMode;
use pscale_wire::{Format, Output, PgError};

pub(crate) use from::CopyIn;
use into::{Column, Destination};
pub(crate) use out::CopyOut;

use crate::answer::Rows;
use crate::dml::Asked;
use crate::error::{Failure, Result, fail};
use crate::locks;
use crate::run::Text;
use crate::see::Seen;
use crate::session::Session;

/// What a `COPY` goes on with.
pub(crate) enum Started {
    /// Its rows to the client.
    Out(Box<Rows>),
    /// The client's.
    In(Box<CopyIn>),
}

fn format(o: &CopyOptions) -> Format {
    match o.format {
        CopyFormat::Binary => Format::Binary,
        _ => Format::Text,
    }
}

/// `CopyGetAttnums`: the places of `names` among `all`, or of all; `table` has them, or a query.
fn places(all: &[&str], names: &[String], table: Option<&str>) -> Result<Vec<usize>> {
    if names.is_empty() {
        return Ok((0..all.len()).filter(|i| !all[*i].is_empty()).collect());
    }
    let mut places = Vec::with_capacity(names.len());
    for name in names {
        let Some(at) = all.iter().position(|c| c == name) else {
            let e = match table {
                Some(t) => format!("column \"{name}\" of relation \"{t}\" does not exist"),
                None => format!("column \"{name}\" does not exist"),
            };
            return fail(b"42703", e);
        };
        if places.contains(&at) {
            let e = format!("column \"{name}\" specified more than once");
            return fail(b"42701", e);
        }
        places.push(at);
    }
    Ok(places)
}

/// Which of `copied`, some of `all`, an option is for.
fn chosen(
    option: &str,
    columns: &Columns,
    all: &[&str],
    copied: &[usize],
    table: Option<&str>,
) -> Result<Vec<bool>> {
    let names = match columns {
        Columns::None => return Ok(vec![false; copied.len()]),
        Columns::All => return Ok(vec![true; copied.len()]),
        Columns::These(names) => names,
    };
    let places = places(all, names, table)?;
    if let Some(at) = places.iter().find(|at| !copied.contains(at)) {
        let e = format!("{option} column \"{}\" not referenced by COPY", all[*at]);
        return fail(b"42P10", e);
    }
    Ok(copied.iter().map(|at| places.contains(at)).collect())
}

/// Whether only a superuser writes to what is in `schema`.
fn is_system(schema: &str) -> bool {
    matches!(schema, "pg_catalog" | "information_schema")
}

fn names(table: &TableDef) -> Vec<&str> {
    table.columns.iter().map(|c| &*c.name).collect()
}

impl Session {
    /// Begins `c`; the client is told what comes.
    pub(crate) async fn copy(&mut self, c: &Copy, out: &mut Output<'_>) -> Result<Started> {
        match &c.what {
            Copied::Query(query) => {
                let options = c.options.as_ref().map_err(Clone::clone)?;
                let query = query.as_ref().map_err(Clone::clone)?;
                let rows = self.start(Text::Simple(&query.text)).await;
                let mut rows = rows.map_err(|e| e.moved(query.before))?;
                let columns = rows.names();
                let names: Vec<&str> = columns.iter().map(String::as_str).collect();
                let all: Vec<usize> = (0..names.len()).collect();
                let quoted = chosen("FORCE_QUOTE", &options.force_quote, &names, &all, None)?;
                rows.copy(CopyOut::begin(options, quoted, &names, out));
                Ok(Started::Out(Box::new(rows)))
            }
            Copied::Table(table, columns) if c.from => self.copy_from(c, table, columns, out).await,
            Copied::Table(table, columns) => {
                let rows = self.copy_table(c, table, columns, out).await?;
                Ok(Started::Out(Box::new(rows)))
            }
        }
    }

    /// Whether `name`, which no table, view or sequence has, is an index's.
    pub(crate) fn is_index(&self, name: &TableName, seen: &Seen) -> bool {
        let mut schemas = match &name.schema {
            Some(s) => std::slice::from_ref(s).iter(),
            None => self.gucs.get().bind.search_path.iter(),
        };
        schemas.any(|s| seen.catalog.relation(s, &name.name).is_some())
    }

    /// The table or view that `name` is, which one opens to read or, if `from`, to write.
    fn opened(&self, name: &TableName, from: bool, seen: &Seen) -> Result<Relation> {
        let bind = &self.gucs.get().bind;
        let schema = name.schema.as_deref().unwrap_or_default();
        let found = relation(&self.sized(seen), bind, schema, &name.name);
        found.map_err(|e| {
            if e.code == SqlState::WRONG_OBJECT_TYPE {
                let way = if from { "to" } else { "from" };
                let e = format!("cannot copy {way} sequence \"{}\"", name.name);
                return PgError::error(*b"42809", e).into();
            }
            if e.code != SqlState::UNDEFINED_TABLE {
                return e.into();
            }
            if !self.is_index(name, seen) {
                return seen.catalog.no_relation(name).into();
            }
            let e = format!("cannot open relation \"{}\"", name.name);
            PgError::error(*b"42809", e)
                .with_detail("This operation is not supported for indexes.")
                .into()
        })
    }

    async fn copy_table(
        &mut self,
        c: &Copy,
        name: &TableName,
        columns: &[String],
        out: &mut Output<'_>,
    ) -> Result<Rows> {
        let seen = self.see().await?;
        let table = match self.opened(name, false, &seen)? {
            Relation::Table(t) => t,
            Relation::View(v) => {
                let e = format!("cannot copy from view \"{}\"", v.name);
                let e: Failure = PgError::error(*b"42809", e).into();
                return Err(e.with_hint("Try the COPY (SELECT ...) TO variant."));
            }
        };
        if table.is_materialized() {
            let e = format!("cannot copy from materialized view \"{}\"", table.name);
            let e: Failure = PgError::error(*b"42809", e).into();
            return Err(e.with_hint("Try the COPY (SELECT ...) TO variant."));
        }
        if table.divided.is_some() {
            let e = format!("cannot copy from partitioned table \"{}\"", table.name);
            let e: Failure = PgError::error(*b"42809", e).into();
            return Err(e.with_hint("Try the COPY (SELECT ...) TO variant."));
        }
        let names = names(&table);
        let copied = places(&names, columns, Some(&table.name))?;
        let options = c.options.as_ref().map_err(Clone::clone)?;
        let of = Some(&*table.name);
        let quoted = chosen("FORCE_QUOTE", &options.force_quote, &names, &copied, of)?;
        let names: Vec<&str> = copied.iter().map(|at| names[*at]).collect();
        let list: Vec<String> = names.iter().map(|n| quote_ident(n)).collect();
        let query = format!(
            "select {} from {}.{}",
            list.join(", "),
            quote_ident(&table.schema),
            quote_ident(&table.name)
        );
        let mut rows = self.start(Text::Simple(&query)).await?;
        rows.copy(CopyOut::begin(options, quoted, &names, out));
        Ok(rows)
    }

    async fn copy_from(
        &mut self,
        c: &Copy,
        name: &TableName,
        columns: &[String],
        out: &mut Output<'_>,
    ) -> Result<Started> {
        let mut seen = self.see().await?;
        let mut locked: Vec<(u64, u64)> = Vec::new();
        // As for any write: the catalog that counts is the one seen after the table is locked.
        let into = loop {
            let table = match self.opened(name, true, &seen)? {
                Relation::Table(t) => t,
                Relation::View(v) => {
                    if is_system(&v.schema) {
                        let e = format!("permission denied for view {}", v.name);
                        return fail(b"42501", e);
                    }
                    let options = c.options.as_ref().map_err(Clone::clone)?;
                    self.check_writable("COPY FROM")?;
                    let (schema, view) = (quote_ident(&v.schema), quote_ident(&v.name));
                    let all = format!("select * from {schema}.{view}");
                    let bind = &self.gucs.get().bind;
                    let all = bind_simple(&self.sized(&seen), bind, &all)?;
                    out.copy_in(format(options), all.columns().len());
                    let e = format!("cannot copy to view \"{}\"", v.name);
                    let e: Failure = PgError::error(*b"42809", e).into();
                    return Err(e.with_hint(
                        "To enable copying to a view, provide an INSTEAD OF INSERT trigger.",
                    ));
                }
            };
            let into = self.way(c, &table, columns, &seen)?;
            if table.is_materialized() {
                self.check_writable("COPY FROM")?;
                let options = c.options.as_ref().map_err(Clone::clone)?;
                out.copy_in(format(options), into.1.len());
                let e = format!("cannot copy to materialized view \"{}\"", table.name);
                return fail(b"42809", e);
            }
            let is_locked = |id: &u32| locked.contains(&locks::at(&seen.catalog, u64::from(*id)));
            let all_are = match &table.divided {
                Some(d) => !locked.is_empty() && d.parts.iter().all(is_locked),
                None => is_locked(&table.id),
            };
            if all_are {
                break into;
            }
            self.check_writable("COPY FROM")?;
            let some = self.lock_whole(&seen, table.id.into(), LockMode::Share);
            locked.extend(some.await?);
            let again = self.see().await?;
            let same = again.catalog.version() == seen.catalog.version();
            seen = again;
            if same {
                break into;
            }
        };
        let (plan, columns, is_plain) = into;
        let options = c.options.as_ref().map_err(Clone::clone)?.clone();
        let table = u32::try_from(plan.write.table.id).ok();
        let table = table.and_then(|id| seen.catalog.by_id(id)).cloned();
        let table = table.ok_or_else(|| SqlError::internal("a COPY to a table not there"))?;
        out.copy_in(format(&options), columns.len());
        let asked = Asked::by(&table, &seen.catalog);
        let row_id = table.row_id().filter(|_| is_plain);
        let before = |id| columns.iter().take_while(|c| c.at < id).count();
        let into = Destination {
            row_id: row_id.map(|id| (before(id), id)),
            st: self.statement(&mut seen, Arc::from([])),
            table,
            columns,
            write: plan.write,
            read: plan.read,
            is_plain,
            asked,
            filters: c.condition.is_some(),
        };
        Ok(Started::In(Box::new(CopyIn::new(into, options))))
    }

    /// How rows go into `table`: the plan, the columns that are read, and whether they need no plan.
    fn way(
        &self,
        c: &Copy,
        table: &Arc<TableDef>,
        columns: &[String],
        seen: &Seen,
    ) -> Result<(pscale_sql::plan::program::CopyPlan, Vec<Column>, bool)> {
        if is_system(&table.schema) {
            let e = format!("permission denied for table {}", table.name);
            return fail(b"42501", e);
        }
        let all = names(table);
        let d = self.gucs.get();
        let plan = |copied: &[usize], defaults: bool, condition: Option<&Part>| {
            let copy = CopyFrom {
                table,
                columns: copied,
                defaults,
                condition,
            };
            let plan = plan_copy(&self.sized(seen), &d.bind, &d.plan, &copy)?;
            Ok::<_, SqlError>((plan, copy.is_plain()))
        };
        let copied = places(&all, columns, Some(&table.name));
        let options = match (&copied, &c.options) {
            (Ok(_), Ok(options)) => options,
            _ => {
                // What is wrong with the condition is said before.
                plan(&places(&all, &[], None)?, false, c.condition.as_ref())?;
                copied?;
                self.check_writable("COPY FROM")?;
                return Err(c.options.clone().err().map_or_else(
                    || SqlError::internal("a COPY refused for nothing").into(),
                    Failure::from,
                ));
            }
        };
        let copied = copied?;
        let (plan, is_plain) = plan(&copied, options.default.is_some(), c.condition.as_ref())?;
        let of = Some(&*table.name);
        let not_null = &options.force_not_null;
        let not_null = chosen("FORCE_NOT_NULL", not_null, &all, &copied, of)?;
        let null = chosen("FORCE_NULL", &options.force_null, &all, &copied, of)?;
        let types = &plan.write.table.columns;
        let column = |(i, at): (usize, &usize)| Column {
            at: *at,
            name: table.columns[*at].name.clone(),
            ty: types[*at].ty,
            has_default: table.columns[*at].has_default(),
            force_null: null[i],
            force_not_null: not_null[i],
        };
        let columns = copied.iter().enumerate().map(column).collect();
        Ok((plan, columns, is_plain))
    }

    /// Hands `data` to `copy`, or ends it if there is none: then its rows' number is returned.
    pub(crate) async fn copy_more(
        &mut self,
        copy: &mut CopyIn,
        data: Option<&[u8]>,
        out: &mut Output<'_>,
    ) -> Result<u64> {
        let evaluates = copy.evaluates();
        if evaluates {
            self.lend();
        }
        let mut notices = Vec::new();
        let done = match data {
            Some(data) => copy.feed(data, &mut notices).await.map(|()| (0, None)),
            None => copy.finish(&mut notices).await,
        };
        if evaluates {
            self.take_back();
        }
        self.notify(&notices, out);
        let (count, after) = done?;
        let write = &copy.to.write;
        self.db.advice.wrote(write.table.id, count, &write.kind);
        if let Some(after) = after {
            Box::pin(self.fire(after)).await?;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
