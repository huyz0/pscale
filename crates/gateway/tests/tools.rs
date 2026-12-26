//! The queries with which common tools read a database's system tables, over one schema: each
//! answers as Postgres 17, but for those listed with their reason in `tools/differs.tsv`.
//!
//! `queries.sql` holds the queries, taken from Postgres's log while the tools ran: a line
//! `--# tool 'parameter' ..`, then the text. `@orders@` stands for the OID of the relation `orders`,
//! `@dboid@` for the database's and `@db@` for its name. `answers.txt` holds what Postgres 17
//! answered, and `ours.txt` what this server does to the queries of `differs.tsv`, so that they
//! are held to it too.

#[path = "support/client.rs"]
mod client;
#[path = "support/script.rs"]
#[allow(dead_code)]
mod script;
#[path = "support/server.rs"]
mod server;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use client::Client;

/// An answer of more rows is kept as their number and a hash.
const SHOWN: usize = 60;

fn file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/tools")
        .join(name)
}

/// The queries of `queries.sql`: the tool, the parameters, the text.
fn queries() -> Vec<(String, String, String)> {
    let all = std::fs::read_to_string(file("queries.sql")).unwrap();
    let one = |q: &str| {
        let (head, sql) = q.split_once('\n').unwrap();
        let (tool, params) = head.split_once(' ').unwrap_or((head, ""));
        (tool.into(), params.into(), sql.trim_end().into())
    };
    all.split("--# ").skip(1).map(one).collect()
}

/// The objects of the schema by their OID, with names that are the same in every server. A table,
/// its type and that of its arrays have one name, as have a constraint and its index: here they may have
/// one OID too.
fn objects(c: &mut Client) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    for sql in [
        "select oid, ltrim(typname::text, '_') from pg_type where oid >= 16384",
        "select oid, conname::text from pg_constraint where oid >= 16384",
        "select oid, 'default ' || adrelid::regclass || adnum from pg_attrdef",
        // The name of a TOAST table has its table's OID in it.
        "select oid, regexp_replace(relname::text, '^(pg_toast)_\\d+', '\\1') from pg_class where oid >= 16384",
        "select oid, '2' from pg_database where datname = current_database() and oid >= 16384",
    ] {
        for l in c.query(sql) {
            assert!(!l.starts_with("error"), "{sql}: {l}");
            if let Some((oid, name)) = l.strip_prefix("row ").and_then(|l| l.split_once(" | ")) {
                all.insert(oid.to_string(), name.to_string());
            }
        }
    }
    all
}

/// `text` with the names of objects for their OIDs.
fn named(text: &str, objects: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let digit = |c: char| c.is_ascii_digit();
        let word = rest.find(|c| !digit(c)).unwrap_or(rest.len());
        out += objects.get(&rest[..word]).map_or(&rest[..word], |n| n);
        rest = &rest[word..];
        let other = rest.find(digit).unwrap_or(rest.len());
        out += &rest[..other];
        rest = &rest[other..];
    }
    out
}

/// What the client shows as hex because it has several lines.
fn lines_shown(value: &str) -> Option<String> {
    let hex = value.strip_prefix("\\x")?;
    let byte = |i: usize| {
        hex.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
    };
    let bytes: Option<Vec<u8>> = (0..hex.len()).step_by(2).map(byte).collect();
    let text = String::from_utf8(bytes?).ok()?;
    Some(text.replace('\n', "\\n"))
}

/// A row without what is another in every database: OIDs, but for the names of their objects, and in
/// columns so `volatile` any number but 0.
fn steady(row: &str, volatile: &[bool], objects: &BTreeMap<String, String>) -> String {
    let Some(values) = row.strip_prefix("row ") else {
        return named(row, objects);
    };
    let value = |(i, v): (usize, &str)| {
        if volatile.get(i) == Some(&true) && !matches!(v, "0" | "null") {
            return "volatile".into();
        }
        named(&lines_shown(v).unwrap_or(v.into()), objects)
    };
    let values: Vec<String> = values.split(" | ").enumerate().map(value).collect();
    format!("row {}", values.join(" | "))
}

/// Which columns of an answer are numbers of transactions, or the version of a column, which
/// Postgres keeps in its options.
fn volatile(answer: &str) -> Vec<bool> {
    let columns = answer.lines().find_map(|l| l.strip_prefix("columns "));
    let columns = columns.unwrap_or_default().split(' ');
    columns
        .map(|c| c.contains(":28:4:-1:") || c.starts_with("attversion:"))
        .collect()
}

/// Whether the whole of `sql` is ordered, not only something in it.
fn is_ordered(sql: &str) -> bool {
    let sql = sql.to_ascii_lowercase();
    let last = sql.rfind("order by").map(|at| &sql[at..]);
    last.is_some_and(|l| l.matches('(').count() == l.matches(')').count())
}

/// FNV-1a.
fn hash(rows: &[String]) -> u64 {
    let bytes = rows.iter().flat_map(|r| r.bytes().chain(*b"\n"));
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// `sql` with the OIDs of the relations that it names between `@`, and the database's name.
fn put(sql: &str, relations: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (i, part) in sql.split('@').enumerate() {
        match relations.get(part) {
            Some(oid) if i % 2 == 1 => out += oid,
            _ if i % 2 == 1 => panic!("no relation {part}: {sql}"),
            _ => out += part,
        }
    }
    out
}

/// Makes the schema at `addr` and gives the answers to all queries there, whole and as they are kept.
fn answers(addr: &str) -> Vec<(String, String)> {
    let login = || Client::login(addr, &[("database", "o"), ("TimeZone", "UTC")]).unwrap();
    let mut c = login();
    let schema = std::fs::read_to_string(file("schema.sql")).unwrap();
    for sql in schema.lines().filter(|l| !l.starts_with("--")) {
        let a = c.query(sql);
        assert!(!a.iter().any(|l| l.starts_with("error")), "{sql}: {a:?}");
    }
    let objects = objects(&mut c);
    let relations = c.query(
        "select relname, oid from pg_class where oid >= 16384 union all \
         select 'dboid', oid from pg_database where datname = 'o'",
    );
    let relations = relations.iter().filter_map(|l| l.strip_prefix("row "));
    let mut relations: BTreeMap<String, String> = relations
        .map(|l| l.split_once(" | ").unwrap())
        .map(|(name, oid)| (name.into(), oid.into()))
        .collect();
    relations.insert("db".into(), "o".into());
    let mut out = Vec::new();
    let mut last = String::new();
    for (tool, params, sql) in queries() {
        // Some set the search path.
        if tool != last {
            (c, last) = (login(), tool);
        }
        let (params, sql) = (put(&params, &relations), put(&sql, &relations));
        let got = if params.is_empty() {
            c.query(&sql)
        } else {
            script::extended(&mut c, "parse", &format!("- {sql}"));
            script::extended(&mut c, "bind", &format!("- - [{params}]"));
            script::extended(&mut c, "describe", "p -");
            script::extended(&mut c, "execute", "- 0");
            script::extended(&mut c, "sync", "")
        };
        let got = client::numbered(&got.join("\n"));
        let volatile = volatile(&got);
        let steady = |l: &str| steady(l, &volatile, &objects);
        let lines = got.lines().map(steady);
        let (mut rows, others): (Vec<_>, Vec<_>) = lines.partition(|l| l.starts_with("row "));
        if !is_ordered(&sql) {
            rows.sort();
        }
        let whole = [&others[..], &rows[..]].concat().join("\n");
        let mut kept = others;
        if rows.len() > SHOWN {
            kept.push(format!("{} rows {:016x}", rows.len(), hash(&rows)));
        } else {
            kept.append(&mut rows);
        }
        out.push((whole, kept.join("\n")));
    }
    out
}

/// The answers of a file: `--# number`, then the answer.
fn kept(name: &str) -> BTreeMap<usize, String> {
    let text = std::fs::read_to_string(file(name)).unwrap();
    let one = |a: &str| {
        let (number, answer) = a.split_once('\n').unwrap();
        (
            number.parse().unwrap(),
            answer.strip_suffix('\n').unwrap().to_string(),
        )
    };
    text.split("--# ").skip(1).map(one).collect()
}

fn keep<'a>(name: &str, answers: impl Iterator<Item = (usize, &'a String)>) {
    let mut text = String::new();
    for (i, a) in answers {
        let _ = writeln!(text, "--# {i}\n{a}");
    }
    std::fs::write(file(name), text).unwrap();
}

/// The queries that answer otherwise than Postgres, with their reasons.
fn differs() -> BTreeMap<usize, String> {
    let text = std::fs::read_to_string(file("differs.tsv")).unwrap();
    let rows = text.lines().filter(|l| !l.starts_with('#'));
    rows.map(|l| l.split_once('\t').expect("a reason"))
        .map(|(number, why)| (number.parse().unwrap(), why.to_string()))
        .collect()
}

#[test]
fn tools_read_what_they_read_from_postgres() {
    let server = server::start(pscale_gateway::Settings::default());
    let got = answers(&server.addr);
    let (theirs, ours, differs) = (kept("answers.txt"), kept("ours.txt"), differs());
    assert_eq!(got.len(), theirs.len(), "answers.txt is of other queries");
    assert!(
        ours.keys().eq(differs.keys()),
        "ours.txt and differs.tsv name different queries"
    );
    let mut wrong = String::new();
    for (i, ((tool, params, sql), (whole, kept))) in queries().iter().zip(&got).enumerate() {
        if ours.contains_key(&i) && *kept == theirs[&i] {
            let _ = writeln!(wrong, "{i} is as Postgres's: no longer one for differs.tsv");
        }
        let expected = ours.get(&i).unwrap_or(&theirs[&i]);
        if kept != expected {
            let shown: String = whole.chars().take(3_000).collect();
            let _ = writeln!(
                wrong,
                "{i}, {tool} {params}\n{sql}\nnow:\n{shown}\nexpected:\n{expected}\n"
            );
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// Writes `ours.txt` for the queries of `differs.tsv`: read what changes in it.
#[test]
#[ignore = "by hand, when a listed difference changes"]
fn record_ours() {
    let server = server::start(pscale_gateway::Settings::default());
    let (got, differs) = (answers(&server.addr), differs());
    let listed = got
        .iter()
        .enumerate()
        .filter(|(i, _)| differs.contains_key(i));
    keep("ours.txt", listed.map(|(i, (_, a))| (i, a)));
}

/// Records the answers of the Postgres 17 at `PSCALE_PG_ADDR`. It has to be the one that `pscale-syscat`
/// was recorded from: another build gives other OIDs to what is there from the beginning.
#[test]
#[ignore = "needs a Postgres 17: scripts/pg17-build.sh start"]
fn record() {
    let addr = std::env::var("PSCALE_PG_ADDR").expect("PSCALE_PG_ADDR");
    let mut admin = Client::login(&addr, &[("database", "postgres")]).unwrap();
    let version = admin.query("show server_version").join(" ");
    assert!(version.contains("row 17."), "{version}");
    let drop = "drop database if exists o with (force)";
    for sql in [
        drop,
        "create database o template template0 encoding 'UTF8' locale 'C'",
    ] {
        let a = admin.query(sql);
        assert!(!a.iter().any(|l| l.starts_with("error")), "{a:?}");
    }
    let got = answers(&addr);
    keep("answers.txt", got.iter().map(|(_, a)| a).enumerate());
    admin.query(drop);
}
