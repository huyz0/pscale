//! Views are bound where they stand, as subqueries that see nothing around them; `tableoid`, and
//! `COLLATE`.

use std::sync::Arc;

use pscale_exec::scalar::eval::Env;
use pscale_sql::cache::Prepared;
use pscale_sql::plan::PlanSettings;
use pscale_sql::{
    Catalog, Constraint, MemCatalog, Settings, SqlError, Statement, TableDef, ViewDef, ViewOptions,
    bind_sql,
};

struct Views {
    tables: MemCatalog,
    version: u64,
    views: Vec<Arc<ViewDef>>,
}

fn view(name: &str, query: &str) -> Arc<ViewDef> {
    Arc::new(ViewDef {
        id: 100_000
            + name
                .bytes()
                .fold(0, |id, b| (id * 31 + u32::from(b)) % 900_000),
        schema: "public".to_string(),
        name: name.to_string(),
        query: query.to_string(),
        search_path: vec!["public".to_string()],
        columns: Vec::new(),
        stood_for: Vec::new(),
        options: ViewOptions::default(),
    })
}

fn views() -> Views {
    let mut tables = MemCatalog::new();
    let ddl = "create table t (a int primary key, b text); create table n (a int, x int)";
    tables.apply_ddl(ddl).unwrap();
    Views {
        tables,
        version: 1,
        views: vec![
            view(
                "big",
                "select a, b as name from t where a > 10 and b <> 'none'",
            ),
            view("many", "select count(*) as n from t"),
            view("nested", "select name from big order by 1"),
            view("outer_name", "select x from t"),
            view("broken", "select a + from t"),
            view("params", "select $1::int as p"),
            view("numbered", "select a from t where a::oid = 'n'::regclass"),
        ],
    }
}

impl Catalog for Views {
    fn version(&self) -> u64 {
        self.version
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.tables.table(schema, name)
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        let mut all = self.views.iter();
        all.find(|v| v.schema == schema && v.name == name).cloned()
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.tables.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.tables.schema_exists(schema)
    }
}

/// The names of the columns, or the error.
fn columns(c: &Views, path: &[&str], sql: &str) -> Result<Vec<String>, SqlError> {
    let settings = Settings {
        search_path: path.iter().map(|s| s.to_string()).collect(),
        standard_conforming_strings: true,
    };
    let bound = bind_sql(c, &settings, sql, &[])?;
    Ok(bound.columns().iter().map(|c| c.name.clone()).collect())
}

#[test]
fn a_view_is_a_subquery_with_a_name() {
    let c = views();
    for (sql, names) in [
        ("select * from big", &["a", "name"][..]),
        ("select big.name from public.big", &["name"]),
        ("select public.big.name from big", &["name"]),
        ("select v.q from big v(q)", &["q"]),
        ("select * from nested, big b", &["name", "a", "name"]),
        ("select n.x from n left join big on big.a = n.a", &["x"]),
        (
            "select 1 from t where a in (select a from big)",
            &["?column?"],
        ),
    ] {
        assert_eq!(columns(&c, &["public"], sql).unwrap(), names, "{sql}");
    }
    // Its own names are looked up as when it was made.
    assert_eq!(
        columns(&c, &["x"], "select * from public.nested").unwrap(),
        ["name"]
    );
}

#[test]
fn what_is_wrong_with_or_in_a_view_is_said() {
    let c = views();
    for (sql, code, message, position) in [
        (
            "select nope from big",
            "42703",
            "column \"nope\" does not exist",
            Some(8),
        ),
        (
            "select t.a from big",
            "42P01",
            "missing FROM-clause entry for table \"t\"",
            Some(8),
        ),
        (
            "select big.a from big v",
            "42P01",
            "invalid reference to FROM-clause entry for table \"big\"",
            Some(8),
        ),
        // It sees nothing of the statement, and has no place in its text.
        (
            "select 1 from n where exists (select 1 from outer_name)",
            "42703",
            "column \"x\" does not exist",
            None,
        ),
        (
            "select * from broken",
            "42601",
            "syntax error at or near \"from\"",
            None,
        ),
        (
            "select * from params",
            "42P02",
            "there is no parameter $1",
            None,
        ),
        (
            "select tableoid from big",
            "42703",
            "column \"tableoid\" does not exist",
            Some(8),
        ),
        (
            "delete from many",
            "55000",
            "cannot delete from view \"many\"",
            None,
        ),
        (
            "insert into many values (1)",
            "55000",
            "cannot insert into view \"many\"",
            None,
        ),
    ] {
        let e = columns(&c, &["public"], sql).unwrap_err();
        let got = (e.code.as_str(), &*e.message, e.position);
        assert_eq!(got, (code, message, position), "{sql}");
    }
}

#[test]
fn a_prepared_statement_is_planned_again_when_its_view_is_another() {
    let mut c = views();
    let (settings, plan, env) = (Settings::default(), PlanSettings::default(), Env::default());
    let new = |c: &Views, sql: &str| Prepared::new(c, &settings, &plan, sql, &[], &env);
    let p = new(&c, "select name from nested where name <> 'x'").unwrap();
    // The literals of the view are none of the statement's.
    assert_eq!(p.program().unwrap().1.len(), 1);
    c.version = 2;
    assert!(p.replanned(&c, &settings, &env).unwrap().is_none());
    c.views[3] = view("broken", "select 1 as one");
    assert!(p.replanned(&c, &settings, &env).unwrap().is_none());
    c.views[0] = view("big", "select a, b as name from t");
    assert!(p.replanned(&c, &settings, &env).unwrap().is_some());
    c.views[0] = view("big", "select a, a as name from t");
    let e = p.replanned(&c, &settings, &env).unwrap_err();
    assert_eq!(e.code.as_str(), "22P02", "{}", e.message);
    c.views.remove(0);
    assert_eq!(
        p.replanned(&c, &settings, &env).unwrap_err().code.as_str(),
        "42P01"
    );
}

#[test]
fn a_row_tells_the_number_of_its_table() {
    let mut c = views();
    let path = ["public"];
    for sql in [
        "select tableoid from t",
        "select t.tableoid from t, n",
        "select x.tableoid from t x left join n on true",
    ] {
        let got = columns(&c, &path, sql);
        assert!(got.is_ok(), "{sql}: {got:?}");
    }
    for (sql, code) in [
        ("select tableoid from t, n", "42702"),
        ("select ctid from t", "0A000"),
        ("select t.xmin from t", "0A000"),
        ("select tableoid from (select * from t) s", "42703"),
        ("select tableoid", "42703"),
        // Nothing in it is never null.
        ("select tableoid from n", "0A000"),
    ] {
        assert_eq!(
            columns(&c, &path, sql).unwrap_err().code.as_str(),
            code,
            "{sql}"
        );
    }
    // But the hidden row id is.
    let mut n = (*c.tables.table("public", "n").unwrap()).clone();
    let mut hidden = n.columns[0].clone();
    (hidden.name, hidden.not_null) = ("".into(), true);
    n.columns.push(hidden);
    c.tables.put(n);
    assert_eq!(
        columns(&c, &path, "select tableoid from n").unwrap(),
        ["tableoid"]
    );
}

#[test]
fn a_collation_changes_nothing_and_must_be_known() {
    let c = views();
    let settings = Settings::default();
    let rel = |sql: &str| match bind_sql(&c, &settings, sql, &[]).unwrap().stmt {
        Statement::Select { rel, .. } => format!("{rel:?}"),
        other => panic!("{other:?}"),
    };
    let plain = rel("select b from t order by b");
    for name in ["\"C\"", "\"default\"", "pg_catalog.\"POSIX\"", "ucs_basic"] {
        assert_eq!(
            rel(&format!("select b from t order by b collate {name}")),
            plain
        );
    }
    for (sql, code) in [
        ("select a collate \"C\" from t", "42804"),
        ("select b collate nope from t", "42704"),
        ("select b collate c from t", "42704"),
        ("select b collate nope.nope from t", "3F000"),
        ("select b collate \"unicode\" from t", "0A000"),
        (
            "select b collate \"C\" < b collate \"POSIX\" from t",
            "0A000",
        ),
    ] {
        assert_eq!(
            columns(&c, &["public"], sql).unwrap_err().code.as_str(),
            code,
            "{sql}"
        );
    }
}

#[test]
fn a_table_that_a_view_names_in_a_text_is_the_one_of_its_own_path() {
    let c = views();
    let settings = Settings {
        search_path: vec!["elsewhere".into()],
        standard_conforming_strings: true,
    };
    let sql = "select * from public.numbered where a <> 'x'::regclass";
    let Statement::Select { rel, .. } = bind_sql(&c, &settings, sql, &[]).unwrap().stmt else {
        panic!("a query");
    };
    let rel = format!("{rel:?}");
    let id = c.tables.table("public", "n").unwrap().id;
    assert!(rel.contains(&format!("Str(\"{id}\")")), "{rel}");
    // The statement's own is looked up when it runs.
    assert!(rel.contains("Str(\"x\")"), "{rel}");
}
