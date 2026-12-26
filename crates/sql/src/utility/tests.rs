use super::*;
use crate::parse::parse;
use crate::types::{INT4, NUMERIC};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::datetime::DateStyle;

mod alter;
mod checks;
mod comment;
mod filled;
mod foreign;
mod schema;
mod view;

/// A name for a check, as the catalog makes one up where nothing else is named.
fn named(column: Option<&str>, before: &[NewCheck]) -> String {
    format!("{}_check{}", column.unwrap_or("t"), before.len())
}

fn one(sql: &str) -> SqlResult<Option<Utility>> {
    let stmts = parse(sql, true).expect(sql);
    utility(&stmts[0], sql)
}

fn ok(sql: &str) -> Utility {
    one(sql).expect(sql).expect(sql)
}

fn err(sql: &str) -> (String, String, Option<u32>) {
    let e = match one(sql) {
        Ok(Some(Utility::CreateTable(t))) => t
            .read()
            .and_then(|mut n| n.settle("public", <&Style>::default(), Some(0), &mut named))
            .expect_err(sql),
        r => r.expect_err(sql),
    };
    (e.code.to_string(), e.message, e.position)
}

#[test]
fn transaction_commands() {
    use {Level::*, Mode::*};
    let begin = |start, modes| Utility::Begin { start, modes };
    assert_eq!(ok("begin"), begin(false, vec![]));
    assert_eq!(
        ok("start transaction isolation level serializable, read only, not deferrable"),
        begin(
            true,
            vec![Isolation(Serializable), ReadOnly(true), Deferrable(false)]
        )
    );
    for (text, level) in [
        ("read uncommitted", ReadUncommitted),
        ("read committed", ReadCommitted),
        ("repeatable read", RepeatableRead),
    ] {
        assert_eq!(
            ok(&format!("set transaction isolation level {text}")),
            Utility::SetTransaction(vec![Isolation(level)])
        );
    }
    assert_eq!(
        ok("set session characteristics as transaction read write, deferrable"),
        Utility::SetCharacteristics(vec![ReadOnly(false), Deferrable(true)])
    );
    for (sql, chain) in [("commit", false), ("end and chain", true)] {
        assert_eq!(ok(sql), Utility::Commit { chain });
    }
    for (sql, chain) in [("abort", false), ("rollback and chain", true)] {
        assert_eq!(ok(sql), Utility::Rollback { chain });
    }
    assert_eq!(ok("savepoint \"A b\""), Utility::Savepoint("A b".into()));
    assert_eq!(ok("release a"), Utility::Release("a".into()));
    assert_eq!(
        ok("rollback to savepoint a"),
        Utility::RollbackTo("a".into())
    );
    assert_eq!(err("prepare transaction 'x'").0, "0A000");
    assert_eq!(
        ok("set transaction snapshot 'x-1'"),
        Utility::SetSnapshot("x-1".into())
    );
}

#[test]
fn settings_commands() {
    let set = |name: &str, values: &[SetValue], local| Utility::Set {
        name: name.into(),
        values: values.to_vec(),
        local,
    };
    let text = |s: &str| SetValue::Text(s.into());
    let number = |s: &str| SetValue::Number(s.into());
    assert_eq!(
        ok("set search_path = a, 'B', public"),
        set(
            "search_path",
            &[text("a"), text("B"), text("public")],
            false
        )
    );
    assert_eq!(
        ok("set local statement_timeout to -5"),
        set("statement_timeout", &[number("-5")], true)
    );
    assert_eq!(ok("set a.b = 1.50"), set("a.b", &[number("1.50")], false));
    assert_eq!(ok("set x = on"), set("x", &[text("on")], false));
    assert_eq!(ok("set x to default"), set("x", &[], false));
    assert_eq!(
        ok("set time zone 'UTC'"),
        set("timezone", &[text("UTC")], false)
    );
    assert_eq!(
        ok("set time zone interval '1' hour"),
        set("timezone", &[text("INTERVAL '01:00:00'")], false)
    );
    assert_eq!(ok("reset x"), Utility::Reset("x".into()));
    assert_eq!(ok("reset all"), Utility::ResetAll);
    assert_eq!(
        ok("show Server_Version"),
        Utility::Show("server_version".into())
    );
    assert_eq!(ok("show all"), Utility::Show("all".into()));
    assert_eq!(ok("discard all"), Utility::DiscardAll);
    assert_eq!(ok("deallocate prepare all").tag(), "DEALLOCATE ALL");
    assert_eq!(ok("discard plans"), Utility::Discard("DISCARD PLANS"));
    assert_eq!(ok("discard sequences").tag(), "DISCARD SEQUENCES");
    assert_eq!(ok("discard temp").tag(), "DISCARD TEMP");
}

#[test]
fn a_table_with_its_keys() {
    let Utility::CreateTable(t) = ok(
        "create table if not exists s.t (a int primary key, b numeric(5,2) default 1 + 2,
         c text not null default 'it''s', unique (b, c), unique (a), constraint k unique (b, c))
         with (fillfactor = 90)",
    ) else {
        panic!()
    };
    assert_eq!(t.table.to_string(), "s.t");
    assert!(t.if_not_exists);
    let mut n = t.read().expect("reads");
    n.settle("public", <&Style>::default(), None, &mut named)
        .expect("settles");
    let columns: Vec<_> = n.columns.iter().map(|c| (&*c.name, c.ty.oid)).collect();
    assert_eq!(columns[..2], [("a", INT4), ("b", NUMERIC)]);
    let not_null: Vec<_> = n.columns.iter().map(|c| c.not_null).collect();
    assert_eq!(not_null, [true, false, true]);
    assert_eq!(n.columns[1].default.as_deref(), Some("1 + 2"));
    assert_eq!(n.columns[2].default.as_deref(), Some("'it''s'"));
    let key = |name: Option<&str>, columns: &[usize]| KeyDef {
        name: name.map(Into::into),
        columns: columns.to_vec(),
    };
    // A key repeated gives its name to the first.
    assert_eq!(n.primary_key, Some(key(None, &[0])));
    assert_eq!(n.uniques, [key(Some("k"), &[1, 2])]);
}

#[test]
fn a_table_names_its_group() {
    let read = |with: &str| {
        let sql = format!("create table t (a int) with ({with})");
        let Utility::CreateTable(t) = ok(&sql) else {
            panic!()
        };
        let mut n = t.read().map_err(|e| (e.code.to_string(), e.message))?;
        n.settle("public", <&Style>::default(), None, &mut named)
            .map_err(|e| (e.code.to_string(), e.message))?;
        Ok::<_, (String, String)>(n.group)
    };
    assert_eq!(read("fillfactor = 90"), Ok(None));
    assert_eq!(read("pscale.group = 7, fillfactor = 90"), Ok(Some(7)));
    let bad = "must be the number of a group";
    for (with, code, message) in [
        ("pscale.group = 0", "22023", bad),
        ("pscale.group = -1", "22023", bad),
        ("pscale.group = 'x'", "22023", bad),
        ("pscale.group", "22023", bad),
        (
            "pscale.group = 1, pscale.group = 1",
            "22023",
            "specified more than once",
        ),
        ("\"group\" = 1", "0A000", "this storage parameter"),
        ("toast.group = 1", "0A000", "this storage parameter"),
        ("pscale.other = 1", "0A000", "this storage parameter"),
        ("pscale.fillfactor = 1", "0A000", "this storage parameter"),
    ] {
        let e = read(with).unwrap_err();
        assert_eq!(e.0, code, "{with}");
        assert!(e.1.contains(message), "{with}: {e:?}");
    }
}

#[test]
fn an_index_and_a_drop() {
    assert_eq!(
        ok("create unique index if not exists i on s.t (b, a asc nulls last)"),
        Utility::CreateIndex(Box::new(CreateIndex {
            name: Some("i".into()),
            table: TableName {
                schema: Some("s".into()),
                name: "t".into(),
                position: Some(40),
            },
            unique: true,
            if_not_exists: true,
            concurrently: false,
            columns: vec!["b".into(), "a".into()],
            classes: vec![Vec::new(); 2],
            expr: None,
            included: Vec::new(),
            using: None,
        }))
    );
    let Utility::DropTable(d) = ok("drop table if exists a, s.b cascade") else {
        panic!()
    };
    assert!(d.if_exists && d.cascade);
    let names: Vec<_> = d.names.iter().map(TableName::to_string).collect();
    assert_eq!(names, ["a", "s.b"]);
}

#[test]
fn the_extension_there_is_can_be_made_and_no_other() {
    for sql in [
        "create extension vector",
        "create extension if not exists vector with schema public version '0.8.0' cascade",
    ] {
        assert_eq!(ok(sql), Utility::CreateExtension);
    }
    assert_eq!(Utility::CreateExtension.tag(), "CREATE EXTENSION");
    let (code, message, _) = err("create extension if not exists hstore");
    let want = ("0A000", "extension \"hstore\" is not available");
    assert_eq!((&*code, &*message), want);
}

#[test]
fn a_database_may_name_its_group() {
    let made = |anchor| Utility::CreateDatabase {
        name: "d".into(),
        anchor,
        spread: false,
    };
    assert_eq!(ok("create database d"), made(None));
    assert_eq!(ok("create database d with anchor = 7"), made(Some(7)));
    assert_eq!(ok("create database d anchor 7"), made(Some(7)));
    for (sql, spread) in [
        ("true", true),
        ("ON", true),
        ("1", true),
        ("'off'", false),
        ("0", false),
        ("default", false),
    ] {
        let sql = format!("create database d with spread = {sql} anchor = 3");
        let want = Utility::CreateDatabase {
            name: "d".into(),
            anchor: Some(3),
            spread,
        };
        assert_eq!(ok(&sql), want);
    }
    for (sql, code, message) in [
        (
            "anchor = 0",
            "22023",
            "anchor must be the number of a group",
        ),
        (
            "anchor = -1",
            "22023",
            "anchor must be the number of a group",
        ),
        (
            "anchor = 'x'",
            "22023",
            "anchor must be the number of a group",
        ),
        ("spread = 7", "22023", "spread requires a Boolean value"),
        ("spread = 'x'", "22023", "spread requires a Boolean value"),
        (
            "spread = on spread = on",
            "42601",
            "conflicting or redundant options",
        ),
        (
            "anchor = 1 anchor = 1",
            "42601",
            "conflicting or redundant options",
        ),
    ] {
        let (c, m, _) = err(&format!("create database d with {sql}"));
        assert_eq!((&*c, &*m), (code, message), "{sql}");
    }
}

#[test]
fn what_is_not_supported_says_so() {
    for sql in [
        "create temp table t (a int)",
        "create unlogged table t (a int)",
        "create table t ()",
        "create table t (a int) inherits (u)",
        "create table t (a int) partition by hash (a)",
        "create table t (a int) tablespace x",
        "create table t (a int) with (autovacuum_enabled = off)",
        "create table t (like u)",
        "create table t (a point[])",
        "create table t (a point)",
        "create table t (a text collate \"C\")",
        "create table t (a text storage external)",
        "create table t (a int unique deferrable)",
        "create table t (a int unique nulls not distinct)",
        "create table t (a int, unique (a) include (a))",
        "create table t (a int generated always as (1) stored)",
        "create table t (a int, exclude (a with =))",
        "create table d.s.t (a int)",
        "create index concurrently i on t (a)",
        "create index i on t (a) where a > 0",
        "create index i on t (a) include (b)",
        "create index i on t (a desc)",
        "create index i on t (a nulls first)",
        "create index i on t ((a + 1))",
        "create index i on t (a collate \"C\")",
        "create index i on t (a) with (fillfactor = 70)",
        "create unique index i on t (a) nulls not distinct",
        "create table u as execute p",
        "create database d template x",
    ] {
        assert_eq!(err(sql).0, "0A000", "{sql}");
    }
    assert_eq!(one("select 1"), Ok(None));
    assert_eq!(one("listen a"), Ok(None));
}

#[test]
fn tags_and_the_end_of_a_failed_block() {
    for (sql, tag, ends) in [
        ("begin", "BEGIN", false),
        ("start transaction", "START TRANSACTION", false),
        ("end", "COMMIT", true),
        ("abort", "ROLLBACK", true),
        ("rollback to a", "ROLLBACK", true),
        ("savepoint a", "SAVEPOINT", false),
        ("release a", "RELEASE", false),
        ("set transaction read only", "SET", false),
        (
            "set session characteristics as transaction read only",
            "SET",
            false,
        ),
        ("set a = 1", "SET", false),
        ("reset a", "RESET", false),
        ("reset all", "RESET", false),
        ("show a", "SHOW", false),
        ("discard all", "DISCARD ALL", false),
        ("create table t (a int)", "CREATE TABLE", false),
        ("create index on t (a)", "CREATE INDEX", false),
        ("drop table t", "DROP TABLE", false),
        ("create database d", "CREATE DATABASE", false),
    ] {
        let u = ok(sql);
        assert_eq!((u.tag(), u.ends_failed_block()), (tag, ends), "{sql}");
    }
}

#[test]
fn each_statement_of_a_text() {
    let sql = "select 'é'; begin;  commit";
    let texts: Vec<_> = parse(sql, true)
        .expect("parses")
        .iter()
        .map(|r| text_of(sql, r).trim().to_string())
        .collect();
    assert_eq!(texts, ["select 'é'", "begin", "commit"]);
}

#[test]
fn a_default_converts_when_it_is_defined() {
    let refused = |code: &str, message: &str, position| (code.into(), message.into(), position);
    assert_eq!(
        err("create table t (a int, b int default 'zz')"),
        refused(
            "22P02",
            "invalid input syntax for type integer: \"zz\"",
            Some(38)
        )
    );
    // A date is kept in the one form every session reads alike; a length is applied as a row is
    // stored.
    let Utility::CreateTable(t) = ok(
        "create table t (a date default '12/31/2024', b varchar(1) default 'zz', c int default '7')",
    ) else {
        panic!()
    };
    let mut n = t.read().expect("reads");
    n.settle("public", <&Style>::default(), None, &mut named)
        .expect("settles");
    let all: Vec<_> = n.columns.iter().map(|c| c.default.as_deref()).collect();
    assert_eq!(all, [Some("'2024-12-31'"), Some("'zz'"), Some("'7'")]);
}

/// `'01/02/2020'` and `'now'` in a default are what they were when the table was made.
#[test]
fn a_default_is_read_under_the_sessions_date_style_and_time() {
    use pscale_exec::scalar::datetime::DateOrder;
    let Utility::CreateTable(t) = ok("create table t (a date default '01/02/2020',
         b timestamp default 'now', c date default 'tomorrow')")
    else {
        panic!()
    };
    let default_of = |order, now| {
        let mut n = t.read().expect("reads");
        let style = DateStyle {
            order,
            ..DateStyle::default()
        };
        n.settle("public", &style.into(), Some(now), &mut named)
            .expect("settles");
        let texts = n.columns.into_iter().map(|c| c.default.expect("set"));
        texts.collect::<Vec<_>>()
    };
    let day = 86_400_000_000;
    let dmy = default_of(DateOrder::Dmy, 0);
    let mdy = default_of(DateOrder::Mdy, day);
    assert_eq!(
        dmy,
        ["'2020-02-01'", "'2000-01-01 00:00:00'", "'2000-01-02'"]
    );
    assert_eq!(
        mdy,
        ["'2020-01-02'", "'2000-01-02 00:00:00'", "'2000-01-03'"]
    );
}

#[test]
fn a_search_index_and_its_drop() {
    let Utility::CreateIndex(c) = ok(
        "create index concurrently on t using hnsw (v public.vector_ip_ops desc) with (m = 8, x.y = on)",
    ) else {
        panic!()
    };
    assert!(c.concurrently && !c.unique && c.name.is_none());
    let using = c.using.unwrap();
    assert_eq!(using.method, "hnsw");
    assert_eq!(using.class, ["public", "vector_ip_ops"]);
    assert_eq!(using.order, Some("ASC/DESC"));
    let given = [("", "m", "8"), ("x", "y", "on")];
    let given = given.map(|(a, b, c)| (a.into(), b.into(), c.into()));
    assert_eq!(using.options, given);
    let included = "create index on t using bm25 (v) include (a, B, (a + 1), c desc)";
    let Utility::CreateIndex(c) = ok(included) else {
        panic!()
    };
    assert_eq!(c.columns, ["v"]);
    let refused = |i: &super::index::Included| i.refused.as_ref().map(|e| e.message.clone());
    let included: Vec<_> = c.included.iter().map(|i| (&*i.name, refused(i))).collect();
    let no_expressions = "expressions are not supported in included columns";
    let no_order = "including column does not support ASC/DESC options";
    let all = [
        ("a", None),
        ("b", None),
        ("", Some(no_expressions.into())),
        ("c", Some(no_order.into())),
    ];
    assert_eq!(included, all);
    let Utility::DropIndex(d) = ok("drop index a, s.b") else {
        panic!()
    };
    assert!(!d.if_exists && !d.cascade && d.names.len() == 2);
    assert_eq!(ok("drop index a").tag(), "DROP INDEX");
    for sql in [
        "create index on t using hnsw (v vector_l2_ops) where v is not null",
        "create index on t using hnsw (v collate \"C\" vector_l2_ops)",
        "create index on t using hnsw (v vector_l2_ops (m = 1))",
    ] {
        assert_eq!(err(sql).0, "0A000", "{sql}");
    }
}
