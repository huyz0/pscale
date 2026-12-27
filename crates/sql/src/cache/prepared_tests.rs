//! Tests of prepared statements.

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

/// What the rows of a table lack may be a megabyte, and the plan keeps it by the table's definition after the
/// catalog has another.
#[test]
fn what_rows_lack_counts() {
    use pscale_exec::row::{Lacked, Short};
    let of = |n: usize| {
        let mut c = catalog();
        let mut t = (*c.table("public", "pt").expect("there")).clone();
        let lacked = vec![Lacked::Value(vec![0; n].into())];
        t.short = Some(Arc::new(Short::new(1, lacked).expect("short")));
        c.put(t);
        // By the tables alone, and by their sizes too.
        [
            "select b from pt",
            "select 1 from pt x join other y on x.a = y.x",
        ]
        .map(|sql| {
            let p = prepared(&c, sql, &Env::default()).expect("prepares");
            p.planned.bytes()
        })
    };
    let (many, few) = (of(100_000), of(1));
    assert!(many[0] - few[0] >= 99_999 && many[1] - few[1] >= 2 * 99_999);
}
