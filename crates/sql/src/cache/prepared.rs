//! Prepared statements (extended protocol `Parse`): planned once with their literals converted
//! as Postgres converts them at `Parse`, and replanned, as `RevalidateCachedQuery` does, when
//! a table they read has changed since, or a schema was made, renamed or dropped: Postgres invalidates a plan by the relations it
//! references, so a table created elsewhere, even one that would now shadow a name, leaves it
//! standing. As there, a different `search_path` also replans. A replan whose result row type
//! differs fails with `0A000`.
//!
//! The plan is the cache's: generic over the literals, whose values follow the statement's own
//! parameters. They are read once, when the statement is prepared, under the session's settings
//! then, and a string that its type does not take is that moment's error. An error of folding a
//! constant (`1/0`) is one of planning, which Postgres does at `Bind`: a hoisted constant raises
//! it when the plan runs, any other is kept until the plan is asked for.

use std::sync::Arc;

use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;

use super::path_bytes;
use crate::bind::Settings;
use crate::bind::{Bound, Statement};
use crate::catalog::Catalog;
use crate::catalog::{TableDef, ViewDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::plan::{Generic, PlanSettings, Program, Sizes, plan_generic, tables as read};
use crate::types::SqlType;
use crate::{OutputColumn, bind_sql};

/// The tables `bound` reads or writes, subqueries' included.
fn tables(bound: &Bound) -> Vec<Arc<TableDef>> {
    let mut out: Vec<_> = bound.stmt.table().cloned().into_iter().collect();
    for rel in bound.stmt.sources().into_iter().flatten() {
        read(rel, &mut out);
    }
    out
}

/// What is the same for every session that prepares a text for parameters of the same types.
#[derive(Debug)]
pub(super) struct Planned {
    pub(super) text: String,
    pub(super) param_types: Vec<SqlType>,
    search_path: Vec<String>,
    /// The schemas that there were ([`Catalog::schema_version`]).
    schemas: u64,
    pub(super) plan_settings: PlanSettings,
    columns: Vec<OutputColumn>,
    params: Vec<SqlType>,
    tables: Vec<Arc<TableDef>>,
    views: Vec<Arc<ViewDef>>,
    /// What the order of its joins was chosen by.
    sizes: Sizes,
    /// It is a `SELECT`.
    reads: bool,
    /// Whether it writes, if only in a `WITH`.
    writes: bool,
    /// The plan, or an error that waits for its first use.
    pub(super) plan: SqlResult<Generic>,
}

impl Planned {
    /// A rough size in bytes.
    pub(super) fn bytes(&self) -> usize {
        let columns = self.columns.iter();
        let names: usize = columns.map(|c| 2 * (size_of_val(c) + c.name.len())).sum();
        size_of::<Self>()
            + names
            + self.text.len()
            + size_of_val(&self.param_types[..])
            + size_of_val(&self.params[..])
            + size_of_val(&self.tables[..])
            + size_of_val(&self.views[..])
            + self.sizes.bytes()
            + path_bytes(&self.search_path)
            + self.plan.as_ref().map_or(0, |p| p.bytes)
    }
}

/// A statement prepared under one catalog version.
#[derive(Debug)]
pub struct Prepared {
    pub(super) planned: Arc<Planned>,
    version: u64,
    /// The literals' values.
    values: Vec<Datum>,
}

fn plan(bound: Bound, settings: &PlanSettings) -> SqlResult<SqlResult<Generic>> {
    match plan_generic(bound, settings) {
        Err(e) if e.code.as_str().starts_with("22") => Ok(Err(e)),
        Err(e) => Err(e),
        Ok(generic) => Ok(Ok(generic)),
    }
}

impl Prepared {
    /// Parses, binds and plans `text` with the declared `param_types`, its literals read under
    /// `env`'s settings and clock.
    pub fn new(
        catalog: &dyn Catalog,
        settings: &Settings,
        plan_settings: &PlanSettings,
        text: &str,
        param_types: &[SqlType],
        env: &Env<'_>,
    ) -> SqlResult<Prepared> {
        let mut bound = bind_sql(catalog, settings, text, param_types)?;
        bound.measure(catalog);
        let planned = Planned {
            reads: matches!(bound.stmt, Statement::Select { .. }),
            writes: bound.stmt.writes(),
            text: text.to_string(),
            param_types: param_types.to_vec(),
            search_path: settings.search_path.clone(),
            schemas: catalog.schema_version(),
            plan_settings: plan_settings.clone(),
            columns: bound.columns().into_iter().cloned().collect(),
            params: bound.params.clone(),
            tables: tables(&bound),
            views: bound.views.clone(),
            sizes: bound.sizes.clone(),
            plan: plan(bound, plan_settings)?,
        };
        Self::of(Arc::new(planned), catalog.version(), env)
    }

    /// The statement `planned` under catalog version `version`, its literals read under `env`.
    pub(super) fn of(planned: Arc<Planned>, version: u64, env: &Env<'_>) -> SqlResult<Prepared> {
        let values = match &planned.plan {
            Ok(p) => p.values(env, &planned.text)?,
            Err(_) => Vec::new(),
        };
        Ok(Prepared {
            planned,
            version,
            values,
        })
    }

    /// The result columns, as `Describe` reports them.
    pub fn columns(&self) -> &[OutputColumn] {
        &self.planned.columns
    }

    /// The parameter types, declared or inferred.
    pub fn params(&self) -> &[SqlType] {
        &self.planned.params
    }

    /// The catalog version the plan was built under.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Its text.
    pub fn text(&self) -> &str {
        &self.planned.text
    }

    /// Whether nothing changed since it was planned, and its tables have about the rows they had.
    pub fn stands(&self, catalog: &dyn Catalog, settings: &Settings) -> bool {
        catalog.version() == self.version
            && self.is_planned_under(settings)
            && !self.planned.sizes.have_changed(catalog)
    }

    /// Whether its names were looked up as `settings` says: if not, it may be about other tables.
    pub fn is_planned_under(&self, settings: &Settings) -> bool {
        settings.search_path == self.planned.search_path
    }

    /// Makes sure that the plan is one for `catalog`'s current version, as
    /// [`replanned`](Self::replanned) says.
    pub fn revalidate(
        &mut self,
        catalog: &dyn Catalog,
        settings: &Settings,
        env: &Env<'_>,
    ) -> SqlResult<()> {
        match self.replanned(catalog, settings, env)? {
            Some(new) => *self = new,
            None => self.keep(catalog),
        }
        Ok(())
    }

    /// The statement planned again for `catalog`'s current version, or `None` if its plan stands:
    /// every table it reads is as it was, those it joins are about as large, `search_path` is the
    /// one it was planned under, the schemas are the same, and no literal is the name of a relation, which was looked up. A new plan whose result row type (column names, types and modifiers) differs fails with `0A000`.
    pub fn replanned(
        &self,
        catalog: &dyn Catalog,
        settings: &Settings,
        env: &Env<'_>,
    ) -> SqlResult<Option<Prepared>> {
        let standing = self.stands(catalog, settings)
            || (settings.search_path == self.planned.search_path
                && catalog.schema_version() == self.planned.schemas
                && !self.planned.sizes.have_changed(catalog)
                && !self
                    .planned
                    .plan
                    .as_ref()
                    .is_ok_and(Generic::names_relations)
                && self.planned.tables.iter().all(|t| {
                    catalog
                        .table(&t.schema, &t.name)
                        .is_some_and(|now| *now == **t)
                })
                && self.planned.views.iter().all(|v| {
                    let now = catalog.view(&v.schema, &v.name);
                    now.is_some_and(|now| Arc::ptr_eq(&now, v) || *now == **v)
                }));
        if standing {
            return Ok(None);
        }
        let new = Self::new(
            catalog,
            settings,
            &self.planned.plan_settings,
            &self.planned.text,
            &self.planned.param_types,
            env,
        )?;
        // equalRowTypes: names, types and modifiers.
        let row = |c: &OutputColumn, d: &OutputColumn| {
            c.name == d.name && (c.ty.oid, c.ty.typmod) == (d.ty.oid, d.ty.typmod)
        };
        let same = new.planned.columns.len() == self.planned.columns.len()
            && new
                .planned
                .columns
                .iter()
                .zip(&self.planned.columns)
                .all(|(c, d)| row(c, d));
        if !same {
            return Err(SqlError::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                "cached plan must not change result type",
            ));
        }
        Ok(Some(new))
    }

    /// Its plan stands under `catalog`'s version too: [`replanned`](Self::replanned) gave none.
    pub fn keep(&mut self, catalog: &dyn Catalog) {
        self.version = catalog.version();
    }

    /// Whether it is a `SELECT`.
    pub fn reads(&self) -> bool {
        self.planned.reads
    }

    /// Whether it writes, as a `SELECT` does whose `WITH` has a write.
    pub fn writes(&self) -> bool {
        self.planned.writes
    }

    /// The plan as its runner wants it, and what follows the statement's own parameters.
    pub fn program(&self) -> SqlResult<(&Program, &[Datum])> {
        match &self.planned.plan {
            Ok(p) => Ok((&p.program, &self.values)),
            Err(e) => Err(e.clone()),
        }
    }

    /// A rough size in bytes, for a session's budget.
    pub fn bytes(&self) -> usize {
        // The values of the text's literals are copies.
        size_of::<Self>() + self.planned.bytes() + self.planned.text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemCatalog;
    use pscale_exec::ops::Ready;

    fn catalog() -> MemCatalog {
        let mut c = MemCatalog::new();
        c.apply_ddl("create table pt (a int4, b text); create table other (x int4)")
            .expect("ddl");
        c
    }

    fn prepared(c: &MemCatalog, sql: &str, env: &Env<'_>) -> SqlResult<Prepared> {
        let s = Settings::default();
        Prepared::new(c, &s, &PlanSettings::default(), sql, &[], env)
    }

    /// Which plan it has now, after a look at the catalog.
    fn plan_ptr(p: &mut Prepared, c: &MemCatalog) -> SqlResult<*const Ready> {
        p.revalidate(c, &Settings::default(), &Env::default())?;
        p.program().map(|(program, _)| match program {
            Program::Read(q) => Arc::as_ptr(q),
            Program::Write(w) => Arc::as_ptr(&w.source),
            Program::With(w) => Arc::as_ptr(&w.before[0].write.source),
        })
    }

    #[test]
    fn replans_only_when_a_table_it_reads_changes() {
        let mut c = catalog();
        let mut p = prepared(&c, "select * from pt", &Env::default()).expect("prepares");
        assert_eq!(p.columns().len(), 2);
        assert!(p.params().is_empty());
        let q = prepared(&c, "select b from pt where a = $1", &Env::default());
        assert_eq!(
            q.expect("prepares").params(),
            &[SqlType::new(crate::types::INT4)][..]
        );
        let first = plan_ptr(&mut p, &c).expect("plan");
        // Another table changing leaves the plan, and moves its version.
        c.apply_ddl("create index other_x on other (x)")
            .expect("ddl");
        assert_eq!(plan_ptr(&mut p, &c), Ok(first));
        assert_eq!(p.version(), c.version());
        // A new index on its table replans with the same row type.
        c.apply_ddl("create index pt_a on pt (a)").expect("ddl");
        let before = plan_ptr(&mut p, &c).expect("replans");
        assert_eq!(p.version(), c.version());
        assert_eq!(plan_ptr(&mut p, &c).expect("same"), before);
    }

    #[test]
    fn a_constant_that_fails_fails_when_the_plan_is_asked_for() {
        let mut c = catalog();
        let new = |sql: &str| prepared(&catalog(), sql, &Env::default());
        // Compared with each other, the constants are no parameters: they are folded.
        let mut p = new("select 1/0 from pt group by 1/0").expect("Parse only binds");
        assert!(p.reads() && p.columns().len() == 1);
        for _ in 0..2 {
            assert_eq!(
                plan_ptr(&mut p, &c).expect_err("folds").code.as_str(),
                "22012"
            );
            c.apply_ddl("create index pt_a on pt (a)").expect("ddl");
        }
        // Hoisted, it fails when it runs.
        assert!(new("select 1/0 from pt").expect("binds").program().is_ok());
        assert!(!new("delete from pt").expect("prepares").reads());
        assert_eq!(new("select x").expect_err("binds").code.as_str(), "42703");
    }

    #[test]
    fn literals_are_read_when_it_is_prepared() {
        use pscale_exec::scalar::datetime::{DateOrder, DateStyle};
        let mut c = catalog();
        let e = prepared(&c, "select 1 where 1 = 'x'", &Env::default()).expect_err("reads");
        assert_eq!((e.code.as_str(), e.position), ("22P02", Some(20)));
        let dmy = Env {
            style: &DateStyle {
                order: DateOrder::Dmy,
                ..DateStyle::default()
            }
            .into(),
            ..Env::default()
        };
        let date = |p: &Prepared| p.program().map(|(_, v)| v.to_vec());
        let sql = "select '01/02/2020'::date, a from pt";
        let mut p = prepared(&c, sql, &dmy).expect("prepares");
        assert_eq!(date(&p), Ok(vec![Datum::Date(7_336)]), "2020-02-01");
        p.revalidate(&c, &Settings::default(), &Env::default())
            .expect("stands");
        assert_eq!(
            date(&p),
            Ok(vec![Datum::Date(7_336)]),
            "whatever is set later"
        );
        // Planned again, it is read again, as Postgres analyses it again.
        c.apply_ddl("create index pt_a on pt (a)").expect("ddl");
        p.revalidate(&c, &Settings::default(), &Env::default())
            .expect("replans");
        assert_eq!(date(&p), Ok(vec![Datum::Date(7_306)]), "2020-01-02");
    }

    #[test]
    fn its_size_grows_with_what_it_holds() {
        let c = catalog();
        let size = |n: usize| {
            let list = vec!["a + 1"; n].join(", ");
            let p = prepared(&c, &format!("select {list} from pt"), &Env::default());
            p.expect("prepares").bytes()
        };
        assert!(size(1_000) > 1_000 * 100, "{}", size(1_000));
        assert!(size(1_000) > 50 * size(1));
    }

    #[test]
    fn a_changed_row_type_fails_as_postgres() {
        for ddl in [
            "create table pt (a int4, bb text)",
            "create table pt (a int4, b text, c int4)",
            "create table pt (a int8, b text)",
        ] {
            let mut c = catalog();
            let mut p = prepared(&c, "select * from pt", &Env::default()).expect("prepares");
            c.drop_table("public", "pt");
            c.apply_ddl(ddl).expect("ddl");
            let e = plan_ptr(&mut p, &c).expect_err(ddl);
            assert_eq!(
                (e.code.as_str(), e.message.as_str()),
                ("0A000", "cached plan must not change result type"),
                "{ddl}"
            );
            // Still refused: the old plan never runs against the new table.
            assert!(plan_ptr(&mut p, &c).is_err());
        }
        // A dropped table fails as binding it fails.
        let mut c = catalog();
        let mut p = prepared(
            &c,
            "select a from pt where a in (select x from other)",
            &Env::default(),
        )
        .expect("prepares");
        c.drop_table("public", "other");
        assert_eq!(
            plan_ptr(&mut p, &c).expect_err("gone").code.as_str(),
            "42P01"
        );
    }

    #[test]
    fn a_changed_search_path_replans() {
        let mut c = catalog();
        c.apply_ddl("create schema s2; create table s2.pt (a int4, b text)")
            .expect("ddl");
        let public = Settings::default();
        let s2 = Settings {
            search_path: vec!["s2".into(), "public".into()],
            ..Settings::default()
        };
        let mut p = Prepared::new(
            &c,
            &public,
            &PlanSettings::default(),
            "select * from pt",
            &[],
            &Env::default(),
        )
        .expect("prepares");
        p.revalidate(&c, &s2, &Env::default()).expect("replans");
        assert_eq!(p.planned.tables[0].schema, "s2");
        p.revalidate(&c, &public, &Env::default()).expect("replans");
        assert_eq!(p.planned.tables[0].schema, "public");
        // Under the same path again, the plan stands.
        let kept = plan_ptr(&mut p, &c).expect("plans");
        assert_eq!(plan_ptr(&mut p, &c), Ok(kept));
    }

    #[test]
    fn a_new_schema_replans() {
        let mut c = catalog();
        let s = Settings {
            search_path: vec!["s3".into(), "public".into()],
            ..Settings::default()
        };
        let (plan, env) = (PlanSettings::default(), Env::default());
        let mut p = Prepared::new(&c, &s, &plan, "select * from pt", &[], &env).expect("prepares");
        assert_eq!(p.planned.tables[0].schema, "public");
        c.apply_ddl("create schema s3; create table s3.pt (a int4, b text)")
            .expect("ddl");
        p.revalidate(&c, &s, &env).expect("replans");
        assert_eq!(p.planned.tables[0].schema, "s3");
    }
}
