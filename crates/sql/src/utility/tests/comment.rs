use super::*;

fn on(sql: &str) -> (CommentOn, Option<String>) {
    match ok(sql) {
        u @ Utility::Comment(_) if u.tag() != "COMMENT" => panic!("{sql}"),
        Utility::Comment(c) => (c.on, c.to),
        u => panic!("{u:?}"),
    }
}

fn table(schema: Option<&str>, name: &str) -> TableName {
    TableName {
        schema: schema.map(str::to_string),
        name: name.into(),
        only: false,
        position: None,
    }
}

#[test]
fn what_a_comment_is_on() {
    let t = || table(None, "t");
    let of_s = || table(Some("s"), "t");
    for (sql, want) in [
        ("table t", CommentOn::Relation(Commented::Table, t())),
        ("view s.t", CommentOn::Relation(Commented::View, of_s())),
        (
            "materialized view t",
            CommentOn::Relation(Commented::Materialized, t()),
        ),
        ("index t", CommentOn::Relation(Commented::Index, t())),
        (
            "sequence s.t",
            CommentOn::Relation(Commented::Sequence, of_s()),
        ),
        ("column t.c", CommentOn::Column(t(), "c".into())),
        ("column s.t.c", CommentOn::Column(of_s(), "c".into())),
        ("constraint c on t", CommentOn::Constraint(t(), "c".into())),
        (
            "constraint c on s.t",
            CommentOn::Constraint(of_s(), "c".into()),
        ),
        ("schema t", CommentOn::Fixed(Fixed::Schema, "t".into())),
        ("database t", CommentOn::Fixed(Fixed::Database, "t".into())),
        (
            "extension t",
            CommentOn::Fixed(Fixed::Extension, "t".into()),
        ),
    ] {
        let got = on(&format!("comment on {sql} is 'x'"));
        assert_eq!(got, (want, Some("x".into())), "{sql}");
    }
    for none in ["null", "''"] {
        assert_eq!(on(&format!("comment on table t is {none}")).1, None);
    }
}

#[test]
fn what_no_comment_is_on() {
    for (sql, code) in [
        ("column c", "42601"),
        ("table a.b.c", "0A000"),
        ("column a.b.c.d", "0A000"),
        ("function f() ", "0A000"),
        ("type t", "0A000"),
        ("role r", "0A000"),
        ("trigger g on t", "0A000"),
    ] {
        assert_eq!(err(&format!("comment on {sql} is 'x'")).0, code, "{sql}");
    }
}
