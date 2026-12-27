//! Tables that a query fills: `CREATE MATERIALIZED VIEW`, `CREATE TABLE AS`, `SELECT INTO` and `REFRESH
//! MATERIALIZED VIEW` (`createas.c`, `matview.c`).

use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::{Table, path_kept};
use pscale_exec::batch::Batch;
use pscale_exec::types::Datum;
use pscale_sql::cache::{PlanCache, Prepared};
use pscale_sql::plan::Program;
use pscale_sql::types::SqlType;
use pscale_sql::utility::{CreateAs, Refresh};
use pscale_sql::{
    Catalog, Constraint, IndexDef, SqlError, SqlState, TableDef, ViewDef, ViewOptions,
};
use pscale_wire::PgError;

use crate::answer::{Rows, Tag};
use crate::dml;
use crate::error::{Failure, Result};
use crate::guc::follow;
use crate::planning::planning;
use crate::see::Seen;
use crate::session::Session;
use crate::source::sizes::Sized;
use crate::written::Written;

/// No schema that somebody typed is called this.
const HERE: &str = "\u{1}";
/// What fills a table, in the names that [`Filling`] has.
const FILL: &str = "INSERT INTO \"\u{1}\".\"into\" SELECT * FROM \"\u{1}\".\"from\"";
/// A row that is there twice, all of whose columns have values.
const TWICE: &str = "SELECT \"into\"::text FROM \"\u{1}\".\"into\" WHERE \"into\" IS NOT NULL \
                     GROUP BY 1 HAVING count(*) > 1 LIMIT 1";

/// A statement's catalog with the table that is filled and the view that its rows are of.
struct Filling<'a> {
    of: Sized<'a>,
    into: Arc<TableDef>,
    from: Option<Arc<ViewDef>>,
}

impl Catalog for Filling<'_> {
    fn version(&self) -> u64 {
        self.of.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        match (schema, name) {
            (HERE, "into") => Some(Arc::clone(&self.into)),
            (HERE, _) => None,
            _ => self.of.table(schema, name),
        }
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        match (schema, name) {
            (HERE, "from") => self.from.clone(),
            (HERE, _) => None,
            _ => self.of.view(schema, name),
        }
    }

    fn table_by_id(&self, id: u32) -> Option<Arc<TableDef>> {
        self.of.table_by_id(id)
    }

    fn view_by_id(&self, id: u32) -> Option<Arc<ViewDef>> {
        self.of.view_by_id(id)
    }

    fn relation_id(&self, schema: &str, name: &str) -> Option<u32> {
        self.of.relation_id(schema, name)
    }

    fn name_of(&self, id: u32) -> Option<(String, String)> {
        self.of.name_of(id)
    }

    fn sequence_schema(&self, id: u32) -> Option<String> {
        self.of.sequence_schema(id)
    }

    fn sequence(&self, schema: &str, name: &str) -> Option<u32> {
        self.of.sequence(schema, name)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.of.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        schema == HERE || self.of.schema_exists(schema)
    }

    fn schema_version(&self) -> u64 {
        self.of.schema_version()
    }

    fn rows(&self, table: &TableDef) -> Option<f64> {
        self.of.rows(table)
    }
}

/// `table` as one that rows are only added to: what its indexes have of them is made once all are there.
fn bare(table: &Table) -> Table {
    let def = TableDef {
        indexes: Vec::new(),
        searches: Vec::new(),
        made: None,
        ..(*table.def).clone()
    };
    Table {
        def: Arc::new(def),
        rows: table.rows.clone(),
        primary_key_name: table.primary_key_name.clone(),
        primary_key_id: table.primary_key_id,
        indexes: Vec::new(),
        unready: Default::default(),
        searches: Vec::new(),
        unique_constraints: Default::default(),
        foreign: Vec::new(),
        referred: Vec::new(),
        group: table.group,
        copies: Arc::clone(&table.copies),
        part: None,
    }
}

/// The error of an index that `REFRESH ... CONCURRENTLY` cannot fill, as an insert tells it.
fn as_inserted(mut e: Failure) -> Failure {
    let object = e.0.object.as_ref();
    let index = object.and_then(|o| o.constraint.as_deref());
    let index = index.unwrap_or_default();
    let message = format!("duplicate key value violates unique constraint \"{index}\"");
    let detail = e.0.detail.as_deref().unwrap_or_default();
    let detail = detail.strip_suffix("is duplicated.").unwrap_or(detail);
    let detail = format!("{detail}already exists.");
    (e.0.message, e.0.detail) = (message.into(), Some(detail.into()));
    e
}

impl Session {
    /// `CREATE MATERIALIZED VIEW`, `CREATE TABLE AS` or `SELECT INTO`: as with a view, the catalog that
    /// counts is the one seen after what the query names is locked. `given` are the types and the values of
    /// its parameters.
    pub(crate) async fn create_as(
        &mut self,
        c: &CreateAs,
        given: (&[SqlType], &[Datum]),
        notices: &mut Vec<PgError>,
    ) -> Result<Rows> {
        let tag = c.tag();
        self.check_writable(tag)?;
        let done = |tag| Ok(Rows::kept(Batch::empty(), tag));
        let mut seen = self.see().await?;
        let new = loop {
            let bind = &self.gucs.get().bind;
            let new = c.read(&self.sized(&seen), bind, given.0, &self.env())?;
            let hold = self
                .db
                .data
                .hold_needed(&seen.txn, &new.query, &seen.catalog);
            self.stop.unless(pin!(hold)).await?;
            let again = self.see().await?;
            let same = again.catalog.version() == seen.catalog.version();
            seen = again;
            if same {
                break new;
            }
        };
        drop(seen);
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let made = self.db.data.create_filled(&txn, c, &new, path);
        let id = match self.stop.unless(pin!(made)).await? {
            Ok(id) => id,
            Err(notice) => {
                self.tell([notice], notices);
                return done(Tag::Plain(tag));
            }
        };
        self.block.define();
        if !c.fills {
            return done(Tag::Plain(tag));
        }
        let from = ViewDef {
            id,
            query: new.text,
            search_path: path_kept(&self.gucs.get().bind.search_path),
            columns: new.query.columns,
            stood_for: new.query.stood_for,
            schema: HERE.into(),
            name: "from".into(),
            options: ViewOptions::default(),
        };
        let count = match c.materialized {
            true => self.fill_view(id, from, (&[], false)).await?,
            false => self.fill(id, from, given).await?,
        };
        done(Tag::Wrote("SELECT", Some(count)))
    }

    /// `REFRESH MATERIALIZED VIEW`.
    pub(crate) async fn refresh(&mut self, r: &Refresh) -> Result<()> {
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let emptied = self.db.data.empty_to_refresh(&txn, r, path);
        let emptied = self.stop.unless(pin!(emptied)).await?;
        if emptied.changed {
            self.block.define();
        }
        if !r.fills {
            return Ok(());
        }
        let from = ViewDef {
            schema: HERE.into(),
            name: "from".into(),
            ..emptied.view
        };
        let as_new = (&emptied.indexes[..], r.concurrently);
        self.fill_view(emptied.table, from, as_new).await?;
        Ok(())
    }

    /// The error of a table with a row that is there twice, if it has one: what `REFRESH ... CONCURRENTLY`
    /// cannot tell apart.
    async fn twice(&mut self, id: u32) -> Result<Option<SqlError>> {
        let mut seen = self.see().await?;
        let table = seen.catalog.by_id(id);
        let table = table.ok_or_else(|| SqlError::internal("a table to be filled is gone"))?;
        let table = bare(table);
        let (Program::Read(query), params) =
            self.plan_filling(TWICE, &seen, &table, None, (&[], &[]))?
        else {
            return Err(SqlError::internal("a SELECT that does not read").into());
        };
        let st = self.statement(&mut seen, params.into());
        self.lend();
        let mut run = st.run(&query, Written::new(&st))?;
        run.start()?;
        let mut row = Batch::empty();
        while run.next(&mut row)? && row.rows() == 0 {}
        self.take_back();
        if row.rows() == 0 {
            return Ok(None);
        }
        let Some(Datum::Text(text)) = row.row(0).into_iter().next() else {
            return Ok(None);
        };
        let name = &table.def.name;
        let e = format!(
            "new data for materialized view \"{name}\" contains duplicate rows without any null columns"
        );
        let e = SqlError::new(SqlState::CARDINALITY_VIOLATION, e);
        Ok(Some(e.with_detail(format!("Row: {text}"))))
    }

    /// [`Session::filled`] with a path on which the query's functions find the same whoever refreshes the
    /// view (`RestrictSearchPath`).
    async fn fill_view(
        &mut self,
        id: u32,
        from: ViewDef,
        indexes: (&[IndexDef], bool),
    ) -> Result<u64> {
        let before = self.gucs.save();
        let path = Some("pg_catalog, pg_temp");
        self.gucs.set_text("search_path", path, false)?;
        let count = self.filled(id, from, indexes).await;
        // What the query set is undone, too.
        self.take_back();
        self.gucs.restore(before);
        if let Some(t) = self.block.begun() {
            t.set_limits(self.gucs.get().limits);
        }
        count
    }

    /// [`Session::fill`] of a materialized view, and of its `indexes`; whether that is `CONCURRENTLY`.
    async fn filled(
        &mut self,
        id: u32,
        from: ViewDef,
        (indexes, concurrently): (&[IndexDef], bool),
    ) -> Result<u64> {
        let count = self.fill(id, from, (&[], &[])).await?;
        let txn = self.define()?;
        for index in indexes {
            let (db, by) = (&self.db.data, self.building());
            let built = Box::pin(db.build_index(&txn, (id, index.id), by));
            let built = self.stop.unless(pin!(built)).await;
            match built {
                Err(e) if concurrently && e.is_of_a_row() => {
                    let twice = self.twice(id).await?;
                    return Err(twice.map_or_else(|| as_inserted(e), Into::into));
                }
                built => built?,
            }
        }
        Ok(count)
    }

    /// Writes the rows of `from` into table `id`, which is locked and has none: how many there are.
    async fn fill(&mut self, id: u32, from: ViewDef, given: (&[SqlType], &[Datum])) -> Result<u64> {
        let mut seen = self.see().await?;
        let table = seen.catalog.by_id(id);
        let table = table.ok_or_else(|| SqlError::internal("a table to be filled is gone"))?;
        let table = bare(table);
        let planned = self.plan_filling(FILL, &seen, &table, Some(from), given)?;
        let Program::Write(write) = &planned.0 else {
            return Err(SqlError::internal("an INSERT that does not write").into());
        };
        let st = self.statement(&mut seen, planned.1.into());
        self.lend();
        let count = Box::pin(dml::fill(&st, &write.source, &table)).await?;
        self.take_back();
        Ok(count)
    }

    fn plan_filling(
        &self,
        sql: &str,
        seen: &Seen,
        into: &Table,
        from: Option<ViewDef>,
        (types, values): (&[SqlType], &[Datum]),
    ) -> Result<(Program, Vec<Datum>)> {
        let catalog = Filling {
            of: self.sized(seen),
            into: Arc::clone(&into.def),
            from: from.map(Arc::new),
        };
        let d = self.gucs.get();
        if !types.is_empty() {
            let planned = planning(sql, || {
                Prepared::new(&catalog, &d.bind, &d.plan, sql, types, &self.env())
            })?;
            let (program, literals) = planned.program()?;
            let values = values.iter().chain(literals).cloned();
            return Ok((program.clone(), values.collect()));
        }
        let mut key = self.key.clone();
        key.catalog_version = catalog.version();
        follow(&mut key, d);
        let planned = planning(sql, || {
            PlanCache::new(0).plan(&catalog, &d.bind, &key, sql, &self.env())
        })?;
        Ok((planned.plan.generic.program.clone(), planned.params))
    }
}
