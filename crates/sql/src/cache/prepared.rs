//! Prepared statements (extended protocol `Parse`): planned once with their literals converted
//! as Postgres converts them at `Parse`, and replanned, as `RevalidateCachedQuery` does, when
//! a table they read has changed since: Postgres invalidates a plan by the relations it
//! references, so a table created elsewhere, even one that would now shadow a name, leaves it
//! standing. As there, a different `search_path` also replans. A replan whose result row type
//! differs fails with `0A000`.

use std::sync::Arc;

use pscale_exec::plan::Query;

use crate::bind::Settings;
use crate::bind::{Bound, Statement};
use crate::catalog::Catalog;
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Rel};
use crate::plan::{PlanSettings, plan_with};
use crate::types::SqlType;
use crate::{OutputColumn, bind_sql};

/// The tables `bound` reads or writes, subqueries' included.
fn tables(bound: &Bound) -> Vec<Arc<TableDef>> {
    fn rel(r: &Rel, out: &mut Vec<Arc<TableDef>>) {
        r.walk(&mut |r| {
            if let Rel::Scan { table, .. } = r {
                out.push(Arc::clone(table));
            }
            r.each_expr(|e| {
                e.visit(&mut |e| {
                    if let Expr::Subquery { rel: sub, .. } = e {
                        rel(sub, out);
                    }
                });
            });
        });
    }
    let mut out = Vec::new();
    match &bound.stmt {
        Statement::Select { rel: r, .. } => rel(r, &mut out),
        Statement::Insert { table, source, .. }
        | Statement::Update { table, source, .. }
        | Statement::Delete { table, source, .. } => {
            out.push(Arc::clone(table));
            rel(source, &mut out);
        }
    }
    out
}

/// A statement prepared under one catalog version.
#[derive(Debug)]
pub struct Prepared {
    text: String,
    param_types: Vec<SqlType>,
    search_path: Vec<String>,
    plan_settings: PlanSettings,
    version: u64,
    columns: Vec<OutputColumn>,
    params: Vec<SqlType>,
    tables: Vec<Arc<TableDef>>,
    query: Query,
}

impl Prepared {
    /// Parses, binds and plans `text` with the declared `param_types`.
    pub fn new(
        catalog: &dyn Catalog,
        settings: &Settings,
        plan_settings: &PlanSettings,
        text: &str,
        param_types: &[SqlType],
    ) -> SqlResult<Prepared> {
        let bound = bind_sql(catalog, settings, text, param_types)?;
        Ok(Prepared {
            text: text.to_string(),
            param_types: param_types.to_vec(),
            search_path: settings.search_path.clone(),
            plan_settings: plan_settings.clone(),
            version: catalog.version(),
            columns: bound.columns().into_iter().cloned().collect(),
            params: bound.params.clone(),
            tables: tables(&bound),
            query: plan_with(&bound, plan_settings)?,
        })
    }

    /// The result columns, as `Describe` reports them.
    pub fn columns(&self) -> &[OutputColumn] {
        &self.columns
    }

    /// The parameter types, declared or inferred.
    pub fn params(&self) -> &[SqlType] {
        &self.params
    }

    /// The catalog version the plan was built under.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The plan to run under `catalog`'s current version: the same one while every table it
    /// reads is as it was and `search_path` is the one it was planned under, a new one
    /// otherwise. A new plan whose result row type
    /// (column names, types and modifiers) differs fails with `0A000`, and the
    /// statement keeps its old plan, which is never run while its tables differ.
    pub fn query(&mut self, catalog: &dyn Catalog, settings: &Settings) -> SqlResult<&Query> {
        let same_path = settings.search_path == self.search_path;
        if catalog.version() == self.version && same_path {
            return Ok(&self.query);
        }
        let standing = same_path
            && self.tables.iter().all(|t| {
                catalog
                    .table(&t.schema, &t.name)
                    .is_some_and(|now| *now == **t)
            });
        if !standing {
            let bound = bind_sql(catalog, settings, &self.text, &self.param_types)?;
            // equalRowTypes: names, types and modifiers.
            let row = |c: &[OutputColumn]| -> Vec<(String, u32, i32)> {
                c.iter()
                    .map(|c| (c.name.clone(), c.ty.oid, c.ty.typmod))
                    .collect()
            };
            let columns: Vec<OutputColumn> = bound.columns().into_iter().cloned().collect();
            if row(&columns) != row(&self.columns) {
                return Err(SqlError::new(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    "cached plan must not change result type",
                ));
            }
            self.query = plan_with(&bound, &self.plan_settings)?;
            self.tables = tables(&bound);
            self.columns = columns;
            self.params = bound.params;
            self.search_path.clone_from(&settings.search_path);
        }
        self.version = catalog.version();
        Ok(&self.query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemCatalog;

    fn catalog() -> MemCatalog {
        let mut c = MemCatalog::new();
        c.apply_ddl("create table pt (a int4, b text); create table other (x int4)")
            .expect("ddl");
        c
    }

    fn query_ptr(p: &mut Prepared, c: &MemCatalog) -> SqlResult<*const Query> {
        p.query(c, &Settings::default()).map(|q| q as *const Query)
    }

    #[test]
    fn replans_only_when_a_table_it_reads_changes() {
        let mut c = catalog();
        let s = Settings::default();
        let mut p = Prepared::new(&c, &s, &PlanSettings::default(), "select * from pt", &[])
            .expect("prepares");
        assert_eq!(p.columns().len(), 2);
        assert!(p.params().is_empty());
        let q = Prepared::new(
            &c,
            &s,
            &PlanSettings::default(),
            "select b from pt where a = $1",
            &[],
        )
        .expect("prepares");
        assert_eq!(
            q.params(),
            &[crate::types::SqlType::new(crate::types::INT4)][..]
        );
        let first = format!("{:?}", p.query(&c, &s).expect("plan"));
        // Another table changing leaves the plan, and moves its version.
        c.apply_ddl("create index other_x on other (x)")
            .expect("ddl");
        assert_eq!(format!("{:?}", p.query(&c, &s).expect("plan")), first);
        assert_eq!(p.version(), c.version());
        // A new index on its table replans with the same row type.
        c.apply_ddl("create index pt_a on pt (a)").expect("ddl");
        let before = query_ptr(&mut p, &c).expect("replans");
        assert_eq!(p.version(), c.version());
        assert_eq!(query_ptr(&mut p, &c).expect("same"), before);
    }

    #[test]
    fn a_changed_row_type_fails_as_postgres() {
        let s = Settings::default();
        for ddl in [
            "create table pt (a int4, bb text)",
            "create table pt (a int4, b text, c int4)",
            "create table pt (a int8, b text)",
        ] {
            let mut c = catalog();
            let mut p = Prepared::new(&c, &s, &PlanSettings::default(), "select * from pt", &[])
                .expect("prepares");
            c.drop_table("public", "pt");
            c.apply_ddl(ddl).expect("ddl");
            let e = p.query(&c, &s).expect_err(ddl);
            assert_eq!(
                (e.code.as_str(), e.message.as_str()),
                ("0A000", "cached plan must not change result type"),
                "{ddl}"
            );
            // Still refused: the old plan never runs against the new table.
            assert!(p.query(&c, &s).is_err());
        }
        // A dropped table fails as binding it fails.
        let mut c = catalog();
        let mut p = Prepared::new(
            &c,
            &s,
            &PlanSettings::default(),
            "select a from pt where a in (select x from other)",
            &[],
        )
        .expect("prepares");
        c.drop_table("public", "other");
        assert_eq!(p.query(&c, &s).expect_err("gone").code.as_str(), "42P01");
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
        )
        .expect("prepares");
        p.query(&c, &s2).expect("replans");
        assert_eq!(p.tables[0].schema, "s2");
        p.query(&c, &public).expect("replans");
        assert_eq!(p.tables[0].schema, "public");
        // Under the same path again, the plan stands.
        let kept = query_ptr(&mut p, &c).expect("plans");
        assert_eq!(query_ptr(&mut p, &c), Ok(kept));
    }
}
