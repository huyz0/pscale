//! `INCLUDE` of a search index on a running node: what is refused, how the catalogs show it, and that the index
//! serves as one without does, whatever becomes of its columns.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, done, login, start, stop, until};

fn store() -> MemStore {
    MemStore::new(Arc::new(TokioTimer::new()), 1)
}

fn all(c: &mut Client, sql: &str) -> Vec<String> {
    ask(c, sql).unwrap()
}

/// The words are Postgres 17.12's of a B-tree with these columns.
#[test]
fn the_catalogs_show_included_columns_as_postgres_does() {
    let data = directory("included-catalogs");
    let running = start(&data, Some(&store()));
    let c = &mut login(&running);
    done(
        c,
        "create table t (id int primary key, body text not null, \"Day\" date not null default '2026-01-01', tag varchar(9), amount numeric, name name)",
    );
    done(
        c,
        "create index i on t using bm25 (body) include (\"Day\", tag, tag) with (text_config = simple)",
    );
    done(
        c,
        "create index on t using gin (to_tsvector('simple', body)) include (name, amount)",
    );
    let defined = "select indexdef from pg_indexes where tablename = 't' order by indexname";
    let bm25 = "CREATE INDEX i ON public.t USING bm25 (body) INCLUDE";
    let gin = "CREATE INDEX t_to_tsvector_name_amount_idx ON public.t USING gin (to_tsvector('simple'::regconfig, body)) INCLUDE (name, amount)";
    let key = "CREATE UNIQUE INDEX t_pkey ON public.t USING btree (id)";
    let shown = |columns: &str| format!("{bm25} ({columns}) WITH (text_config=simple)");
    assert_eq!(
        all(c, defined),
        [&*shown("\"Day\", tag, tag"), key, gin],
        "as they were made"
    );
    let columns = "select indnatts, indnkeyatts, indkey, array_length(string_to_array(indclass::text, ' '), 1), indoption, array_length(string_to_array(indcollation::text, ' '), 1) from pg_index join pg_class c on c.oid = indexrelid where c.relname = ";
    assert_eq!(
        all(c, &format!("{columns}'i'")),
        ["4 | 1 | 2 3 4 4 | 1 | 0 | 1"]
    );
    assert_eq!(
        all(c, &format!("{columns}'t_to_tsvector_name_amount_idx'")),
        ["3 | 1 | 0 6 5 | 1 | 0 | 1"]
    );
    let attributes = "select attname, attnum, atttypid::regtype, atttypmod, attnotnull, atthasdef, attcollation from pg_attribute join pg_class c on c.oid = attrelid where relname = ";
    assert_eq!(
        all(c, &format!("{attributes}'i' order by attnum")),
        [
            "body | 1 | text | -1 | f | f | 100",
            "Day | 2 | date | -1 | f | f | 0",
            "tag | 3 | character varying | 13 | f | f | 0",
            "tag1 | 4 | character varying | 13 | f | f | 0",
        ]
    );
    let of_gin = format!("{attributes}'t_to_tsvector_name_amount_idx' order by attnum");
    assert_eq!(
        all(c, &of_gin)[1..],
        [
            "name | 2 | name | -1 | f | f | 0",
            "amount | 3 | numeric | -1 | f | f | 0",
        ]
    );
    let each = "select pg_get_indexdef('i'::regclass, n, true) from generate_series(1, 5) n";
    assert_eq!(all(c, each), ["body", "\"Day\"", "tag", "tag", ""]);

    done(c, "alter table t rename \"Day\" to d");
    done(c, "alter table t alter tag type text");
    assert_eq!(all(c, defined)[0], shown("d, tag, tag"));
    // An index goes with a column that it includes.
    done(c, "alter table t drop column amount");
    assert_eq!(all(c, defined), [&*shown("d, tag, tag"), key]);
    done(c, "alter table t drop column tag");
    assert_eq!(all(c, defined), [key]);
    stop(running);
}

#[test]
fn what_no_index_can_include_is_refused() {
    let data = directory("included-refused");
    let running = start(&data, Some(&store()));
    let c = &mut login(&running);
    done(
        c,
        "create table t (id int primary key, body text, w tsvector, v vector(2), n int)",
    );
    let many = vec!["n"; 32].join(", ");
    let of = |rest: &str| format!("create index k on t using gin (w) include ({rest})");
    let lacks = |what| format!("42P17 | M including column does not support {what}");
    let no_expressions = "0A000 | M expressions are not supported in included columns".to_string();
    let unknown = "42703 | M column \"nope\" does not exist".to_string();
    for (sql, error) in [
        (of("nope"), unknown.clone()),
        (of("nope, n desc, (n + 1)"), unknown.clone()),
        (of("(n + 1), nope"), no_expressions.clone()),
        (of("lower(body)"), no_expressions),
        (of("body collate \"C\" text_ops desc"), lacks("a collation")),
        (of("body text_ops desc"), lacks("an operator class")),
        (of("n desc nulls last"), lacks("ASC/DESC options")),
        (of("n asc"), lacks("ASC/DESC options")),
        (of("n nulls first, nope"), lacks("NULLS FIRST/LAST options")),
        (of("ctid, nope"), unknown.clone()),
        (
            of("ctid"),
            "0A000 | M index creation on system columns is not supported".into(),
        ),
        (
            of(&many),
            "54011 | M cannot use more than 32 columns in an index".into(),
        ),
        // What is wrong with the key comes first.
        (
            "create index k on t using gin (n) include (nope)".into(),
            "42704 | M data type integer has no default operator class for access method \"gin\""
                .into(),
        ),
        (
            "create index k on t using hnsw (nope) include (n desc)".into(),
            unknown,
        ),
        (
            "create index k on t (n) include (id)".into(),
            "0A000 | M INCLUDE is not supported".into(),
        ),
    ] {
        let refused = ask(c, &sql).unwrap_err();
        assert!(refused.contains(&error), "{sql}: {refused}");
    }
    // One less, of any type, is taken, by every method, and nothing of the refused ones is left.
    done(c, &of(&vec!["n"; 31].join(", ")));
    done(
        c,
        "create index on t using hnsw (v vector_l2_ops) include (v, w, id)",
    );
    done(c, "create index on t using ivfflat (v) include (body)");
    done(
        c,
        "create index on t using bm25 (body) include (body) with (text_config = simple)",
    );
    let names = "select indexname from pg_indexes where tablename = 't' order by 1";
    assert_eq!(
        all(c, names),
        [
            "k",
            "t_body_body1_idx",
            "t_pkey",
            "t_v_body_idx",
            "t_v_v1_w_id_idx"
        ]
    );
    stop(running);
}

/// Rows of an index only: a scan divides by zero.
const BY_WORD: &str =
    "select id from t where 1 / far is not null and w @@ 'cat'::tsquery order by id";
const BY_RANK: &str = "select id from t where 1 / far is not null order by body <@> 'cat' limit 3";
const BY_PLACE: &str = "select id from t where 1 / far is not null order by v <-> '[5,5]' limit 3";
const INDEXES: [&str; 3] = ["g", "b", "h"];

#[test]
fn an_index_with_included_columns_serves_as_one_without() {
    let data = directory("included");
    let store = store();
    let running = start(&data, Some(&store));
    let c = &mut login(&running);
    done(
        c,
        "create table t (id int primary key, far int, body text, w tsvector, v vector(2), n int, tag text, price float8)",
    );
    done(
        c,
        "insert into t select i, 1, 'dog', 'dog', format('[%s,0]', i)::vector, i, repeat('x', i), i / 7.0 from generate_series(0, 1999) i; update t set far = 0 where id = 0",
    );
    done(
        c,
        "update t set body = 'cat ' || repeat('pad ', id), w = 'cat', v = format('[5,%s]', 5 + id / 10.0)::vector where id in (3, 5, 9)",
    );
    // Rows that lack a column follow in no index's way.
    done(c, "alter table t add column late text default 'as it was'");
    done(
        c,
        "create index g on t using gin (w) include (n, tag, late, price)",
    );
    done(
        c,
        "create index b on t using bm25 (body) include (late, n, tag) with (text_config = simple)",
    );
    done(
        c,
        "create index h on t using hnsw (v vector_l2_ops) include (price, late)",
    );
    let served = |c: &mut Client, want: &[&str]| {
        for i in INDEXES {
            until(c, i, "ready");
        }
        for sql in [BY_WORD, BY_RANK, BY_PLACE] {
            assert_eq!(all(c, sql), want, "{sql}");
        }
    };
    served(c, &["3", "5", "9"]);
    // Its own writes, one of an included column alone.
    done(
        c,
        "begin; update t set n = null, tag = repeat('long', 999), late = null where id = 3; update t set price = 'NaN' where id = 5",
    );
    for sql in [BY_WORD, BY_RANK, BY_PLACE] {
        assert_eq!(all(c, sql), ["3", "5", "9"], "{sql}");
    }
    done(c, "delete from t where id = 5; commit");
    done(
        c,
        "insert into t (id, far, body, w, v) values (10, 1, 'cat', 'cat', '[5,5]') on conflict (id) do update set (body, w, v) = (excluded.body, excluded.w, excluded.v)",
    );
    let first = |mut rows: Vec<String>| {
        rows.sort_by_key(|r| r.parse::<u32>().unwrap());
        rows
    };
    let now = |c: &mut Client| [BY_WORD, BY_RANK, BY_PLACE].map(|sql| first(all(c, sql)));
    let want = [["3", "9", "10"]; 3];
    assert_eq!(now(c), want);
    // A column that gets another type, and rows stored anew.
    done(c, "alter table t alter n type bigint using n * 2");
    for i in INDEXES {
        until(c, i, "ready");
    }
    assert_eq!(now(c), want);
    done(c, "create table other (id int)");
    stop(running);
    let running = start(&data, Some(&store));
    let c = &mut login(&running);
    for i in INDEXES {
        until(c, i, "ready");
    }
    assert_eq!(now(c), want);
    // They go with a column each.
    done(c, "alter table t drop column price");
    let left = "select indexname from pg_indexes where tablename = 't' order by 1";
    assert_eq!(all(c, left), ["b", "t_pkey"]);
    stop(running);
}
