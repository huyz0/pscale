//! Which relations and other objects a statement defines or writes, so that what depends on a
//! refused statement is told from what answers wrongly.

use std::collections::BTreeSet;

/// The words and quoted names of `sql`, lowered as Postgres lowers them; strings are left out.
pub fn words(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = sql.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\'' {
            chars.by_ref().find(|(_, c)| *c == '\'');
        } else if c == '"' {
            let end = chars.by_ref().find(|(_, c)| *c == '"');
            out.push(sql[i + 1..end.map_or(sql.len(), |e| e.0)].to_string());
        } else if c.is_alphabetic() || c == '_' {
            let mut end = i + c.len_utf8();
            while let Some((j, c)) = chars.next_if(|(_, c)| c.is_alphanumeric() || *c == '_') {
                end = j + c.len_utf8();
            }
            out.push(sql[i..end].to_lowercase());
        }
    }
    out
}

/// What `sql` names in its texts, if it looks up an object by one.
pub fn named_in_texts(sql: &str) -> Vec<String> {
    let takes = |w: &String| ["regclass", "pg_get_viewdef"].contains(&w.as_str());
    if !words(sql).iter().any(takes) {
        return Vec::new();
    }
    let texts = sql.split('\'').skip(1).step_by(2);
    texts.flat_map(words).collect()
}

/// What `sql` creates, drops, changes or writes.
pub fn targets(sql: &str) -> BTreeSet<String> {
    const BEFORE: &[&str] = &[
        "table",
        "view",
        "index",
        "sequence",
        "function",
        "procedure",
        "type",
        "schema",
        "domain",
        "aggregate",
        "operator",
        "trigger",
        "rule",
        "into",
        "update",
        "prepare",
        "declare",
        "copy",
        "truncate",
        "cluster",
        "collation",
        "language",
        "cursor",
    ];
    const SKIPPED: &[&str] = &[
        "if",
        "not",
        "exists",
        "only",
        "concurrently",
        "temp",
        "temporary",
        "unlogged",
        "public",
        "pg_temp",
    ];
    const NOT_NAMES: &[&str] = &[
        "as",
        "bigint",
        "bool",
        "boolean",
        "by",
        "char",
        "commit",
        "date",
        "from",
        "int",
        "int2",
        "int4",
        "int8",
        "integer",
        "key",
        "null",
        "numeric",
        "of",
        "on",
        "record",
        "returning",
        "select",
        "set",
        "smallint",
        "text",
        "timestamp",
        "to",
        "values",
        "varchar",
        "with",
    ];
    let words = words(sql);
    let first = words.first().map_or("", String::as_str);
    let writes = [
        "create", "drop", "alter", "insert", "update", "delete", "copy", "truncate", "prepare",
        "declare", "merge", "with", "select", "cluster", "explain",
    ];
    let mut out = BTreeSet::new();
    // A setting changed in a block that then fails on one side only.
    if matches!(first, "set" | "reset") {
        let name = words[1..]
            .iter()
            .find(|w| !matches!(&***w, "session" | "local"));
        out.extend(name.cloned());
    }
    if !writes.contains(&first) {
        return out;
    }
    let define = matches!(first, "create" | "drop" | "alter");
    for (i, w) in words.iter().enumerate() {
        let after = BEFORE.contains(&&**w)
            || (define && w == "on")
            // `RENAME TO b`.
            || (define && w == "to" && i > 0 && words[i - 1] == "rename")
            || (w == "from" && i > 0 && words[i - 1] == "delete");
        if after {
            let name = words[i + 1..].iter().find(|w| !SKIPPED.contains(&&***w));
            // Not a name: `INSERT INTO ... SELECT`, `CREATE FUNCTION ... AS`, a type's name.
            out.extend(name.filter(|n| !NOT_NAMES.contains(&&***n)).cloned());
        }
    }
    // `DROP TABLE a, b` and `TRUNCATE a, b`.
    if matches!(first, "drop" | "truncate") {
        let kinds = ["drop", "truncate", "cascade", "restrict"];
        out.extend(
            words
                .iter()
                .filter(|w| !BEFORE.contains(&&***w) && !SKIPPED.contains(&&***w))
                .filter(|w| !kinds.contains(&&***w))
                .cloned(),
        );
    }
    out
}

#[test]
fn a_statement_tells_what_it_writes() {
    for (sql, want) in [
        (
            "create unique index if not exists i on T (a)",
            &["i", "t"][..],
        ),
        ("insert into \"A b\" select 'into x' from u", &["A b"]),
        ("DELETE FROM only t where a = 1", &["t"]),
        ("drop table a, b cascade", &["a", "b"]),
        ("with x as (delete from t returning *) select 1", &["t"]),
        ("select a from t", &[]),
        (
            "create function f(a int) returns table (b int) as 'x' language sql",
            &["b", "f", "sql"],
        ),
        ("alter table t alter column a type int", &["t"]),
        ("alter index if exists i rename to j", &["i", "j"]),
        ("alter table t rename a to b", &["t"]),
        ("set local work_mem to 1", &["work_mem"]),
    ] {
        let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(targets(sql), want, "{sql}");
    }
}
