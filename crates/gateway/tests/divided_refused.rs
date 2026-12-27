//! What Postgres does with a table that is divided or with a partition, and this server refuses to do rather than
//! do otherwise (decision OQ-102): each is refused by its name, and leaves everything as it was.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;

/// The error that `sql` ends with; empty if it has none.
fn error(c: &mut Client, sql: &str) -> String {
    let all = c.query(sql);
    let error = all
        .iter()
        .find_map(|l| l.strip_prefix("error | S ERROR | "));
    error.unwrap_or_default().to_string()
}

fn done(c: &mut Client, all: &[&str]) {
    for sql in all {
        assert_eq!(error(c, sql), "", "{sql}");
    }
}

#[test]
fn a_partition_alone_may_not_differ() {
    let s = server::start(Settings::default());
    let c = &mut Client::login(&s.addr, &[("database", "o")]).unwrap();
    done(
        c,
        &[
            "create table p (a int not null, b int, c int not null) partition by hash (a)",
            "create table p0 partition of p for values with (modulus 1, remainder 0)",
            "insert into p values (1, 1, 1)",
        ],
    );
    for (sql, what) in [
        ("alter table p0 alter b set not null", "NOT NULL on"),
        ("alter table p0 add check (b > 0)", "a CHECK constraint on"),
        ("alter table p0 add primary key (a)", "a primary key on"),
    ] {
        let e = format!("C 0A000 | M {what} a partition alone is not supported");
        assert_eq!(error(c, sql), e, "{sql}");
    }
    done(
        c,
        &[
            // It is so already, by its parent's word.
            "alter table p0 alter c set not null",
            "insert into p values (2, null, 1), (3, -1, 1), (3, -1, 1)",
        ],
    );
}

#[test]
fn nothing_refers_to_a_partition() {
    let s = server::start(Settings::default());
    let c = &mut Client::login(&s.addr, &[("database", "o")]).unwrap();
    done(
        c,
        &[
            "create table p (a int primary key, b int) partition by hash (a)",
            "create table p0 partition of p for values with (modulus 1, remainder 0)",
            "create table r (a int)",
        ],
    );
    let e = "C 0A000 | M a foreign key that refers to a partitioned table or a partition is not supported";
    for of in ["p", "p0"] {
        let add = format!("alter table r add foreign key (a) references {of}");
        assert_eq!(error(c, &add), e);
        let new = format!("create table r2 (a int references {of} (a))");
        assert_eq!(error(c, &new), e);
    }
    done(c, &["insert into r values (7)"]);
}

#[test]
fn a_table_whose_key_says_otherwise_is_not_attached() {
    let s = server::start(Settings::default());
    let c = &mut Client::login(&s.addr, &[("database", "o")]).unwrap();
    done(
        c,
        &[
            "create table r (id int primary key)",
            "insert into r values (1)",
            "create table p (a int not null, b int, constraint k foreign key (b) references r) \
             partition by hash (a)",
            "create table q (a int not null, b int, constraint k foreign key (b) references r \
             on delete cascade)",
            "insert into q values (1, 1)",
        ],
    );
    let attach = "alter table p attach partition q for values with (modulus 1, remainder 0)";
    let e = "C 0A000 | M attaching a table with another constraint \"k\" than its parent has is not supported";
    assert_eq!(error(c, attach), e);
    let count = |c: &mut Client, t: &str| c.query(&format!("select count(*) from {t}"))[1].clone();
    assert_eq!(
        (count(c, "p"), count(c, "q")),
        ("row 0".into(), "row 1".into())
    );
    done(c, &["alter table q drop constraint k", attach]);
    assert!(error(c, "delete from r").starts_with("C 23503"));
}

#[test]
fn a_table_with_a_search_index_keeps_its_columns_places() {
    let s = server::start(Settings::default());
    let c = &mut Client::login(&s.addr, &[("database", "o")]).unwrap();
    done(
        c,
        &[
            "create table p (a int not null, v tsvector) partition by hash (a)",
            "create table q (a int not null, gone int, v tsvector)",
            "insert into q (a, v) values (1, 'one two')",
            "create index on q using gin (v)",
            "alter table q drop column gone",
        ],
    );
    let attach = "alter table p attach partition q for values with (modulus 1, remainder 0)";
    let e = "C 0A000 | M attaching a table that had columns the partitioned table never had, while a \
             search index has one of its columns is not supported";
    assert_eq!(error(c, attach), e);
    let found = "select a from q where v @@ 'two'::tsquery";
    assert_eq!(c.query(found)[1], "row 1");
}
