use super::*;

fn made(sql: &str) -> CreateSchema {
    match ok(sql) {
        Utility::CreateSchema(c) => *c,
        u => panic!("{u:?}"),
    }
}

/// The elements as they are run: the kind and the text of each name.
fn read(sql: &str, name: &str) -> SqlResult<Vec<(&'static str, String)>> {
    let c = made(sql);
    let all = c.elements(name, true)?;
    let one = |e: &Element<'_>| {
        let u = e.read(name)?;
        let of = match &u {
            Utility::CreateTable(c) => c.table.to_string(),
            Utility::CreateIndex(c) => c.table.to_string(),
            Utility::CreateSequence(c) => c.name.to_string(),
            Utility::CreateView(v) => v.name.to_string(),
            u => panic!("{u:?}"),
        };
        Ok((u.tag(), of))
    };
    all.iter().map(one).collect()
}

#[test]
fn whose_a_new_schema_is() {
    for (sql, name, owner) in [
        ("create schema s", Some("s"), Owner::Me),
        ("create schema if not exists s", Some("s"), Owner::Me),
        ("create schema authorization current_user", None, Owner::Me),
        (
            "create schema authorization a",
            None,
            Owner::Role("a".into()),
        ),
        (
            "create schema s authorization public",
            Some("s"),
            Owner::Role("public".into()),
        ),
    ] {
        let c = made(sql);
        assert_eq!((c.name.as_deref(), &c.owner), (name, &owner), "{sql}");
        assert_eq!(c.if_not_exists, sql.contains("not exists"));
        assert!(c.elements("s", true).unwrap().is_empty());
    }
}

#[test]
fn what_is_in_a_new_schema_is_made_in_order() {
    let sql = "create /* create */ schema s create index on t (a) \
               create view v as select 1 as create, x.create from t x -- create\n \
               create table t (a int default 'create'::text::int, \"create\" int) \
               create sequence s.q";
    let want = [
        ("CREATE SEQUENCE", "s.q"),
        ("CREATE TABLE", "s.t"),
        ("CREATE VIEW", "s.v"),
        ("CREATE INDEX", "s.t"),
    ];
    let got = read(sql, "s").unwrap();
    let got: Vec<_> = got.iter().map(|(tag, of)| (*tag, &**of)).collect();
    assert_eq!(got, want);
    let e = read(sql, "other").unwrap_err();
    assert_eq!(e.code, SqlState::INVALID_SCHEMA_DEFINITION);
    let e = "CREATE specifies a schema (s) different from the one being created (other)";
    assert_eq!(read(sql, "other").unwrap_err().message, e);
    let e = read("create schema s grant select on t to public", "s").unwrap_err();
    assert_eq!(e.code, SqlState::FEATURE_NOT_SUPPORTED);
}

#[test]
fn an_error_in_a_new_schema_has_its_place_in_the_whole() {
    // Behind another statement, and letters of more than a byte.
    let sql = "select 'éé'; create schema s create table t (a nope)";
    let raw = parse(sql, true).unwrap();
    let Ok(Some(Utility::CreateSchema(c))) = utility(&raw[1], sql) else {
        panic!("a schema");
    };
    let all = c.elements("s", true).unwrap();
    let Utility::CreateTable(t) = all[0].read("s").unwrap() else {
        panic!("a table");
    };
    let e = t.read().unwrap_err();
    let at = sql.chars().position(|c| c == 'n').unwrap() as u32;
    assert_eq!(
        (e.position, &*e.message),
        (Some(at + 1), "type \"nope\" does not exist")
    );
}

#[test]
fn what_is_dropped_altered_and_moved() {
    let Utility::DropSchema(d) = ok("drop schema if exists a, \"B c\" cascade") else {
        panic!("a DROP");
    };
    assert_eq!(d.names, ["a", "B c"]);
    assert!(d.if_exists && d.cascade);
    let Utility::DropSchema(d) = ok("drop schema a restrict") else {
        panic!("a DROP");
    };
    assert!(!d.if_exists && !d.cascade);
    for (sql, change) in [
        ("rename to b", SchemaChange::Name("b".into())),
        ("owner to b", SchemaChange::Owner(Owner::Role("b".into()))),
        ("owner to session_user", SchemaChange::Owner(Owner::Me)),
    ] {
        let u = ok(&format!("alter schema a {sql}"));
        assert_eq!(u.tag(), "ALTER SCHEMA");
        let name = "a".to_string();
        assert_eq!(u, Utility::AlterSchema(AlterSchema { name, change }));
    }
    for (sql, of, tag) in [
        ("table", Kind::Table, "ALTER TABLE"),
        ("view", Kind::View, "ALTER VIEW"),
        ("sequence", Kind::Sequence, "ALTER SEQUENCE"),
    ] {
        let u = ok(&format!("alter {sql} if exists s.t set schema b"));
        assert_eq!(u.tag(), tag);
        let Utility::SetSchema(s) = u else {
            panic!("{sql}");
        };
        assert_eq!((s.of, s.if_exists, &*s.to), (of, true, "b"));
        assert_eq!(s.relation.to_string(), "s.t");
    }
    for sql in [
        "alter function f() set schema s",
        "alter type t owner to b",
        "alter database d owner to b",
    ] {
        let raw = parse(sql, true).unwrap();
        let e = utility(&raw[0], sql).unwrap_err();
        assert_eq!(e.code, SqlState::FEATURE_NOT_SUPPORTED, "{sql}");
    }
}
