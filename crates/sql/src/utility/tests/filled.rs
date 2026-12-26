//! `CREATE MATERIALIZED VIEW`, `REFRESH`, `CREATE TABLE AS` and `SELECT INTO`.

use pscale_exec::scalar::eval::Env;

use super::*;
use crate::utility::{CreateAs, Explained};
use crate::{MemCatalog, Settings};

fn made(sql: &str) -> CreateAs {
    match ok(sql) {
        Utility::CreateAs(c) => *c,
        other => panic!("{other:?}"),
    }
}

fn read(sql: &str) -> SqlResult<crate::utility::FilledBy> {
    let stmts = parse(sql, true).expect(sql);
    let Ok(Some(Utility::CreateAs(c))) = utility(&stmts[stmts.len() - 1], sql) else {
        panic!("{sql}");
    };
    c.read(
        &MemCatalog::new(),
        &Settings::default(),
        &[],
        &Env::default(),
    )
}

#[test]
fn what_is_made_is_told() {
    let c = made("create materialized view if not exists s.v (a) as select 1 with no data");
    assert_eq!(c.name.to_string(), "s.v");
    assert!(c.materialized && c.if_not_exists && !c.fills);
    let c = made("create table v as select 1");
    assert!(!c.materialized && !c.if_not_exists && c.fills);
    let c = made("select 1 into s.v");
    assert_eq!(c.name.to_string(), "s.v");
    assert!(!c.materialized && !c.if_not_exists && c.fills);
    let Utility::Refresh(r) = ok("refresh materialized view concurrently s.v") else {
        panic!();
    };
    assert!(r.concurrently && r.fills);
    let Utility::Refresh(r) = ok("refresh materialized view v with no data") else {
        panic!();
    };
    assert!(!r.concurrently && !r.fills);
    let Utility::DropMaterialized(d) = ok("drop materialized view if exists v, w cascade") else {
        panic!();
    };
    assert!(d.if_exists && d.cascade && d.names.len() == 2);
    for (sql, tag) in [
        (
            "create materialized view v as select 1",
            "CREATE MATERIALIZED VIEW",
        ),
        ("create table v as select 1", "CREATE TABLE AS"),
        ("select 1 into v", "SELECT INTO"),
        ("refresh materialized view v", "REFRESH MATERIALIZED VIEW"),
        ("drop materialized view v", "DROP MATERIALIZED VIEW"),
        (
            "alter materialized view v rename to w",
            "ALTER MATERIALIZED VIEW",
        ),
        (
            "alter materialized view v owner to me",
            "ALTER MATERIALIZED VIEW",
        ),
    ] {
        assert_eq!(ok(sql).tag(), tag, "{sql}");
    }
}

/// The text is the query alone, without what is in front of it and behind.
#[test]
fn the_query_is_kept_as_text() {
    for (sql, text) in [
        ("create materialized view v as select 1", "select 1"),
        (
            "create materialized view v as select 1 with data",
            "select 1",
        ),
        (
            "create table v (a) as select 1 as as /* c */ with no data",
            "select 1 as as",
        ),
        ("create table v as (select 1) with no data;", "(select 1)"),
        ("create table v as values (1, 2) -- c", "values (1, 2)"),
        ("select 1 as into into v", "select 1 as into"),
        (
            "select 'ü', 2 into table \"a b\".v where true",
            "select 'ü', 2 where true",
        ),
        ("select 1 into v union select 2 with data", ""),
        (
            "select 0; with q as (select 1) select * into v from q",
            "with q as (select 1) select * from q",
        ),
    ] {
        if text.is_empty() {
            assert!(parse(sql, true).is_err(), "{sql}");
            continue;
        }
        let kept = read(sql).expect(sql).text;
        let words: Vec<_> = kept.split_whitespace().collect();
        assert_eq!(words.join(" "), text, "{sql}");
    }
    let named = read("create table v (x, y) as select 1 as a, 2 as b, 3 as c").unwrap();
    let names: Vec<_> = named
        .query
        .columns
        .iter()
        .map(|c| c.name.to_string())
        .collect();
    assert_eq!(names, ["x", "y", "c"]);
    assert_eq!(named.refused, None);
    let e = read("create table v (x, y) as select 1")
        .unwrap()
        .refused
        .unwrap();
    assert_eq!(
        (e.code.as_str(), &*e.message),
        ("42601", "too many column names were specified")
    );
}

/// Positions are those in what was sent.
#[test]
fn what_is_wrong_with_the_query_is_told_first() {
    for (sql, state, position) in [
        (
            "create unlogged materialized view v as select nope",
            "42703",
            Some(47),
        ),
        (
            "create unlogged materialized view v as select 1",
            "0A000",
            None,
        ),
        ("create temp table v as select nope", "42703", Some(31)),
        ("create temp table v as select 1", "0A000", None),
        ("create unlogged table v as select 1", "0A000", None),
        ("create table v tablespace x as select 1", "0A000", None),
        ("create table v using x as select 1", "0A000", None),
        ("select 'ü'; select 'ü', nope into v", "42703", Some(25)),
        ("select 'ü'; select 'ü' into v from nope", "42P01", Some(36)),
        ("create table v as select 1 into w", "42601", Some(33)),
        ("create table v as select $1", "42P02", Some(26)),
        (
            "create table v as with q as (delete from nope returning 1) select 1",
            "42P01",
            Some(42),
        ),
    ] {
        let e = read(sql).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.position),
            (state, position),
            "{sql}: {}",
            e.message
        );
    }
}

#[test]
fn an_explain_is_of_the_query() {
    for (sql, text) in [
        (
            "explain select 1 as a into v where true",
            "select 1 as a where true",
        ),
        (
            "explain (costs off) create table v as select 1 with no data",
            "select 1",
        ),
        ("explain create materialized view v as select 1", "select 1"),
    ] {
        let Utility::Explain(e) = ok(sql) else {
            panic!("{sql}");
        };
        let Explained::Query(q) = e.what else {
            panic!("{sql}");
        };
        let words: Vec<_> = q.text.split_whitespace().collect();
        assert_eq!(words.join(" "), text, "{sql}");
        let analyzed = sql
            .replacen("explain", "explain analyze", 1)
            .replace("analyze (costs off)", "(analyze)");
        assert_eq!(err(&analyzed).0, "0A000", "{analyzed}");
    }
}
