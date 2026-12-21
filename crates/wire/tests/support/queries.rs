//! The query conversations: simple and extended query, errors and recovery,
//! row limits, malformed messages, cancel and edge values (AC-5 to AC-13).

use super::*;

/// Appends the query conversations to `v`.
pub fn conversations(v: &mut Vec<(&'static str, Vec<Act>)>) {
    // AC-5: simple query.
    let mut simple = login();
    for sql in [
        "SELECT 1",
        "SELECT 1 AS a, 'x'::text AS b, NULL::int8 AS c, true AS d",
        "",
        ";",
        "SELECT 1; SELECT 1/0; SELECT 2",
        "SELECT 1; SELEC 2",
        "BEGIN",
        "SELECT 1/0",
        "SELECT 1",
        "ROLLBACK",
        "SELEC 1",
        "SELECT generate_series(1,3) AS n",
        "COMMIT",
        "BEGIN; SELECT 1/0",
        "COMMIT",
    ] {
        simple.push(q(sql));
        simple.push(ready(1));
    }
    v.push(("simple_query", simple));
    // AC-6: extended query.
    let mut ext = login();
    ext.extend([
        parse("s1", "SELECT $1::int4 AS v", &[23]),
        describe(b'S', "s1"),
        bind("", "s1", &[0], &[Some(b"42")], &[1]),
        describe(b'P', ""),
        execute("", 0),
        sync(),
        ready(1),
        parse("", "SELECT 1", &[]),
        bind("", "", &[], &[], &[]),
        describe(b'P', ""),
        execute("", 0),
        parse("", "SELECT 2", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        sync(),
        ready(1),
        parse("", "", &[]),
        bind("", "", &[], &[], &[]),
        describe(b'P', ""),
        execute("", 0),
        sync(),
        ready(1),
        parse("", "BEGIN", &[]),
        describe(b'S', ""),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        sync(),
        ready(1),
        parse("", "COMMIT", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        sync(),
        ready(1),
        bind("", "s1", &[1], &[Some(&7i32.to_be_bytes())], &[]),
        execute("", 0),
        bind("", "s1", &[], &[None], &[]),
        execute("", 0),
        close(b'S', "s1"),
        close(b'P', ""),
        sync(),
        ready(1),
        bind("", "s1", &[], &[None], &[]),
        sync(),
        ready(1),
    ]);
    v.push(("extended_query", ext));
    // AC-7: protocol errors.
    let mut errs = login();
    errs.extend([
        parse("s1", "SELECT 1", &[]),
        parse("s1", "SELECT 2", &[]),
        sync(),
        ready(1),
        bind("", "nope", &[], &[], &[]),
        sync(),
        bind("", "", &[], &[], &[]),
        sync(),
        describe(b'S', "nope"),
        sync(),
        describe(b'S', ""),
        sync(),
        describe(b'P', "nope"),
        sync(),
        execute("nope", 0),
        sync(),
        execute("", 0),
        sync(),
        close(b'S', "nope"),
        close(b'P', "nope"),
        sync(),
        ready(8),
        parse("s2", "SELECT $1::int4 AS v", &[23]),
        bind("", "s2", &[0, 0], &[Some(b"1")], &[]),
        sync(),
        bind("", "s2", &[], &[], &[]),
        sync(),
        bind("", "s2", &[2], &[Some(b"1")], &[]),
        sync(),
        bind("p", "s2", &[7], &[Some(b"1")], &[]),
        sync(),
        bind("", "s1", &[5], &[], &[]),
        execute("", 0),
        sync(),
        bind("", "s2", &[], &[Some(b"1")], &[0, 1]),
        sync(),
        bind("", "s1", &[], &[], &[5]),
        describe(b'P', ""),
        execute("", 0),
        sync(),
        bind("p", "s1", &[], &[], &[]),
        bind("p", "s1", &[], &[], &[]),
        sync(),
        ready(8),
        parse("", "SELEC 1", &[]),
        sync(),
        ready(1),
    ]);
    v.push(("extended_errors", errs));
    // AC-8: recovery, pipelining and Flush.
    let mut pipe = login();
    pipe.extend([
        parse("", "SELECT 1", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        parse("", "SELECT 1/0", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        parse("", "SELECT 2", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        q("SELECT 2"),
        sync(),
        ready(1),
        parse("", "SELECT 2", &[]),
        send("Flush", msg(b'H', &[])),
        Act::Read(Until::Count(1)),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        sync(),
        ready(1),
        parse("", "SELEC", &[]),
        send("CopyDone outside COPY", msg(b'c', &[])),
        send("Flush", msg(b'H', &[])),
        sync(),
        sync(),
        ready(2),
        send("CopyData outside COPY", msg(b'd', b"xx")),
        sync(),
        ready(1),
        parse("", "BEGIN", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        parse("", "SELECT 1/0", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 0),
        sync(),
        ready(1),
        parse("", "SELECT 1", &[]),
        sync(),
        q("ROLLBACK"),
        ready(2),
    ]);
    v.push(("pipeline_and_recovery", pipe));
    // AC-9: row limits and portals across transactions.
    let mut lim = login();
    lim.extend([
        parse("", "SELECT generate_series(1,5) AS n", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 2),
        execute("", 2),
        execute("", 2),
        execute("", 2),
        sync(),
        ready(1),
        parse("", "SELECT generate_series(1,2) AS n", &[]),
        bind("", "", &[], &[], &[]),
        execute("", 2),
        execute("", 2),
        sync(),
        ready(1),
        parse("g", "SELECT generate_series(1,3) AS n", &[]),
        bind("p", "g", &[], &[], &[]),
        sync(),
        execute("p", 1),
        sync(),
        ready(2),
        q("BEGIN"),
        ready(1),
        bind("p", "g", &[], &[], &[]),
        execute("p", 1),
        sync(),
        execute("p", 1),
        sync(),
        q("COMMIT"),
        ready(3),
    ]);
    v.push(("row_limits", lim));
    // A named portal bound beside the unnamed one leaves it in place.
    let mut both = login();
    both.extend([
        parse("s", "SELECT 1", &[]),
        bind("", "s", &[], &[], &[]),
        bind("p", "s", &[], &[], &[]),
        execute("", 0),
        execute("p", 0),
        sync(),
        ready(1),
    ]);
    v.push(("named_beside_unnamed_portal", both));
    // Describe in a failed block: rows are refused with 25P02, before any
    // reply; a statement without rows still answers.
    let mut failed = login();
    failed.extend([
        parse("s", "SELECT 1", &[]),
        parse("r", "ROLLBACK", &[]),
        sync(),
        ready(1),
        q("BEGIN"),
        ready(1),
        bind("p", "s", &[], &[], &[]),
        sync(),
        ready(1),
        q("SELECT 1/0"),
        ready(1),
        describe(b'S', "s"),
        sync(),
        ready(1),
        describe(b'P', "p"),
        sync(),
        ready(1),
        describe(b'S', "r"),
        bind("", "r", &[], &[], &[]),
        describe(b'P', ""),
        execute("", 0),
        sync(),
        ready(1),
    ]);
    v.push(("describe_in_failed_block", failed));
    // An error the front end raises itself fails the block too.
    let mut own = login();
    own.extend([
        q("BEGIN"),
        ready(1),
        describe(b'P', "nope"),
        sync(),
        ready(1),
        q("SELECT 1"),
        ready(1),
        q("ROLLBACK"),
        ready(1),
        q("BEGIN"),
        ready(1),
        bind("", "nope", &[], &[], &[]),
        sync(),
        ready(1),
        q("ROLLBACK"),
        ready(1),
    ]);
    v.push(("own_error_in_block", own));
    // AC-10: fatal and silent protocol errors.
    let mut bad = login();
    bad.extend([
        send("message type 'y'", msg(b'y', &[])),
        Act::Read(Until::Closed),
    ]);
    v.push(("unknown_message_type", bad));
    let mut short = login();
    short.extend([
        send("Sync with length 3", vec![b'S', 0, 0, 0, 3]),
        Act::Read(Until::Closed),
    ]);
    v.push(("message_length_under_4", short));
    let mut long = login();
    long.extend([
        send("Sync with length 10,001", vec![b'S', 0, 0, 0x27, 0x11]),
        Act::Read(Until::Closed),
    ]);
    v.push(("small_message_over_limit", long));
    let mut term = login();
    term.extend([
        parse("", "SELEC", &[]),
        send("Terminate", msg(b'X', &[])),
        Act::Read(Until::Closed),
    ]);
    v.push(("terminate_while_skipping", term));
    let mut eof = login();
    eof.extend([
        send("half a Query", vec![b'Q', 0, 0, 0, 20, b'S']),
        Act::Read(Until::Count(0)),
    ]);
    v.push(("end_inside_a_message", eof));
    // AC-12: cancel.
    let mut cancel = login();
    cancel.extend([
        q("SELECT pg_sleep(5)"),
        // Postgres sends nothing of a statement until it ends, so the
        // cancel goes out without waiting for a reply.
        Act::Pause(300),
        Act::CancelFromAnotherConnection { wrong_key: false },
        ready(1),
        q("SELECT pg_sleep(0)"),
        ready(1),
    ]);
    v.push(("cancel_running_statement", cancel));
    let mut wrong = login();
    wrong.extend([
        q("SELECT pg_sleep(1)"),
        Act::Pause(300),
        Act::CancelFromAnotherConnection { wrong_key: true },
        ready(1),
    ]);
    v.push(("cancel_with_wrong_key", wrong));
    // AC-13: edge values, text and binary.
    let mut edge = login();
    for sql in [EDGE, EDGE2] {
        edge.extend([
            q(sql),
            ready(1),
            parse("", sql, &[]),
            bind("", "", &[], &[], &[1]),
            describe(b'P', ""),
            execute("", 0),
            sync(),
            ready(1),
        ]);
    }
    v.push(("edge_values", edge));
}

/// Startup values that are not UTF-8, which Postgres takes as bytes.
pub fn non_utf8_startup(v: &mut Vec<(&'static str, Vec<Act>)>) {
    // Parameter values are bytes to Postgres: one that is not UTF-8.
    let raw = |user: &[u8], app: &[u8]| {
        let mut b = 0x0003_0000u32.to_be_bytes().to_vec();
        for (k, v) in [
            (&b"user"[..], user),
            (b"database", b"postgres"),
            (b"application_name", app),
        ] {
            b.extend(k);
            b.push(0);
            b.extend(v);
            b.push(0);
        }
        b.push(0);
        let mut m = ((b.len() + 4) as u32).to_be_bytes().to_vec();
        m.extend(b);
        m
    };
    v.push((
        "startup_non_utf8_application_name",
        vec![
            send(
                "StartupMessage 3.0 user=postgres application_name=\\xff",
                raw(b"postgres", b"a\xffb"),
            ),
            Act::Scram("secret"),
            Act::Read(Until::Ready(1)),
        ],
    ));
    v.push((
        "startup_non_utf8_user",
        vec![
            send("StartupMessage 3.0 user=\\xff", raw(b"\xff", b"x")),
            // Accepted: authentication starts (and fails later, as for any unknown role).
            Act::Read(Until::Count(1)),
        ],
    ));
}
