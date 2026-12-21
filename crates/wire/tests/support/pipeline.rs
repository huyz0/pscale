//! Conversations over the statements of Postgres's `libpq_pipeline` tests
//! that its shipped traces do not cover: the `uniqviol` and
//! `pipelined_insert` tables, parameters in binary, cursors, warnings and
//! suspended portals. Replayed against the pipeline test engine, recorded
//! from Postgres 17 like the others, as `libpq_<name>.txt`.

use super::*;

const INT4: u32 = 23;
const INT8: u32 = 20;

/// Appends the pipeline conversations to `v`.
pub fn conversations(v: &mut Vec<(&'static str, Vec<Act>)>) {
    // `uniqviol`: a duplicate key fails the block and skips to Sync.
    let insert = "insert into ppln_uniqviol values ($1, $2) returning id";
    let mut c = login();
    for sql in [
        "drop table if exists ppln_uniqviol;create table ppln_uniqviol(id bigint primary key, idata bigint)",
        "begin",
    ] {
        c.extend([q(sql), ready(1)]);
    }
    c.extend([parse("insertion", insert, &[INT8, INT8]), sync(), ready(1)]);
    for id in [b"1", b"2", b"1", b"3"] {
        c.push(bind("", "insertion", &[], &[Some(id), Some(b"42")], &[]));
        c.push(execute("", 0));
    }
    c.extend([sync(), ready(1)]);
    for sql in [
        "SELECT 1",
        "rollback",
        "SELECT id FROM ppln_uniqviol",
        "commit",
        "begin",
        "begin",
        "commit",
        "drop table if exists ppln_uniqviol",
    ] {
        c.extend([q(sql), ready(1)]);
    }
    v.push(("libpq_uniqviol", c));

    // `pipelined_insert`'s table, with parameters in text, binary and NULL.
    let mut c = login();
    for sql in [
        "DROP TABLE IF EXISTS pq_pipeline_ins",
        "CREATE UNLOGGED TABLE pq_pipeline_ins(id serial primary key, itemno integer,int8filler int8);",
    ] {
        c.extend([q(sql), ready(1)]);
    }
    let insert = "INSERT INTO pq_pipeline_ins(itemno,int8filler) VALUES ($1, $2)";
    c.extend([
        parse("my_insert", insert, &[INT4, INT8]),
        bind("", "my_insert", &[], &[Some(b"1"), Some(b"10")], &[]),
        execute("", 0),
        bind(
            "",
            "my_insert",
            &[1],
            &[Some(&2i32.to_be_bytes()), Some(&20i64.to_be_bytes())],
            &[],
        ),
        execute("", 0),
        bind("", "my_insert", &[], &[Some(b"3"), None], &[]),
        execute("", 0),
        sync(),
        ready(1),
        bind("", "my_insert", &[1], &[Some(b"\0\0\x01"), None], &[]),
        execute("", 0),
        sync(),
        ready(1),
        bind("", "my_insert", &[], &[Some(b"four"), None], &[]),
        execute("", 0),
        sync(),
        ready(1),
    ]);
    for sql in [
        "SELECT itemno FROM pq_pipeline_ins",
        "SELECT * FROM pq_pipeline_ins",
        "DROP TABLE IF EXISTS pq_pipeline_ins",
    ] {
        c.extend([q(sql), ready(1)]);
    }
    v.push(("libpq_insert", c));

    // A cursor fetched through the extended protocol, then closed twice;
    // its FETCH statement described once it is gone (Postgres 17.9 crashed
    // here, 17.12 answers 34000 after the parameters).
    let mut c = login();
    c.extend([
        q("BEGIN"),
        ready(1),
        q("DECLARE cursor_two CURSOR FOR SELECT 1"),
        ready(1),
        parse("f", "FETCH 1 FROM cursor_two", &[]),
        describe(b'S', "f"),
        bind("", "f", &[], &[], &[]),
        execute("", 0),
        sync(),
        ready(1),
        q("FETCH 1 FROM cursor_two"),
        ready(1),
        q("CLOSE cursor_two"),
        ready(1),
        describe(b'S', "f"),
        sync(),
        ready(1),
        q("ROLLBACK"),
        ready(1),
        q("CLOSE cursor_two"),
        ready(1),
    ]);
    // A portal cannot take a SQL cursor's name.
    c.extend([
        q("BEGIN"),
        ready(1),
        q("DECLARE cursor_three CURSOR FOR SELECT 1"),
        ready(1),
        parse("", "SELECT 1", &[]),
        bind("cursor_three", "", &[], &[], &[]),
        sync(),
        ready(1),
        q("ROLLBACK"),
        ready(1),
    ]);
    v.push(("libpq_cursor", c));

    // Suspended portals, an empty query, a prepared statement's four
    // columns, an error from a simple query and a SET.
    let mut c = login();
    c.extend([
        parse("", "SELECT generate_series(1, 5)", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 2),
        execute("", 2),
        execute("", 0),
        sync(),
        ready(1),
        parse(
            "select_one",
            "SELECT $1, '42', $1::numeric, interval '1 sec'",
            &[INT4],
        ),
        bind("", "select_one", &[], &[Some(b"7")], &[]),
        describe(b'P', ""),
        execute("", 0),
        sync(),
        ready(1),
    ]);
    for sql in ["", "SELECT 0/0", "SET lc_messages TO 'C'", "SELECT 3"] {
        c.extend([q(sql), ready(1)]);
    }
    v.push(("libpq_portals", c));
}
