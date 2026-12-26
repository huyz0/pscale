//! Tables divided by a hash answer as the same tables in one piece do (AC-91): random writes, then
//! random reads, whose order is compared where they ask for one.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;
#[path = "support/statements.rs"]
mod statements;

use client::Client;
use pscale_gateway::Settings;
use pscale_sim::Entropy;
use server::Running;
use statements::{ROWS, read, write};
use std::time::Duration;

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

/// The answer to `sql`: of an error only the code, for its text may name a table.
fn answer(c: &mut Client, sql: &str) -> Vec<String> {
    let all = c.query(sql).into_iter();
    all.filter_map(|l| match l.split_once("| C ") {
        Some((_, rest)) if l.starts_with("error") => Some(rest[..5].to_string()),
        _ if l.starts_with("row") || l.starts_with("done") => Some(l),
        _ => None,
    })
    .collect()
}

fn done(c: &mut Client, sql: &str) {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
}

/// `t` and `s` divided, by columns of their own and into another number of parts, and `u` and `v`
/// that are not.
fn define(c: &mut Client) {
    let columns = "id int, a int, b text, c numeric, primary key (a, id)";
    done(c, &format!("create table u ({columns})"));
    done(
        c,
        &format!("create table t ({columns}) partition by hash (a)"),
    );
    done(c, &format!("create table v ({columns})"));
    done(
        c,
        &format!("create table s ({columns}) partition by hash (id, a)"),
    );
    for (t, modulus) in [("t", 3), ("s", 5)] {
        for r in 0..modulus {
            let values = format!("with (modulus {modulus}, remainder {r})");
            done(
                c,
                &format!("create table {t}{r} partition of {t} for values {values}"),
            );
        }
    }
    for t in ["t", "u", "s", "v"] {
        done(c, &format!("create index on {t} (b, c)"));
        done(c, &format!("create index on {t} (id)"));
        let values = "i, i * 7919 % 211, case when i % 9 > 0 then 'b' || i % 40 end, i % 17 / 4.0";
        let of = format!("generate_series(1, {ROWS}) i");
        done(c, &format!("insert into {t} select {values} from {of}"));
    }
}

/// `sql` over the divided tables and over the others.
fn both(c: &mut Client, sql: &str, seed: u64) {
    // The whole tables of either kind stand for both of `T` and `S`.
    let on = |t: &str, s: &str| {
        let sql = sql.replace(" T ", &format!(" {t} "));
        sql.replace("T.c", &format!("{t}.c"))
            .replace(" S ", &format!(" {s} "))
    };
    let mut run = |sql: String| {
        // Outside a transaction there is none, which harms nobody.
        c.query("savepoint w");
        let said = answer(c, &sql);
        if said.last().is_some_and(|l| l == "23505") {
            c.query("rollback to w");
        }
        said
    };
    let whole = run(on("u", "v"));
    let divided = run(on("t", "s"));
    assert!(
        whole == divided,
        "{seed} {sql}: {} of {}: {:?} {:?}",
        divided.len(),
        whole.len(),
        divided.first(),
        whole.first()
    );
}

fn check(s: &Running) {
    let c = &mut login(s);
    define(c);
    for seed in 0..80 {
        let r = &mut Entropy::new(seed);
        let ways = ["enable_seqscan", "enable_indexscan", "enable_sort"];
        for way in ways {
            let on = ["on", "off"][usize::from(r.below(3) == 0)];
            c.query(&format!("set {way} = {on}"));
        }
        let end = ["rollback", "commit"][usize::from(r.below(2) == 0)];
        done(c, "begin");
        for _ in 0..r.below(3) {
            // The second pair stays as it is but for this, so that joins find rows.
            both(c, &write(r), seed);
        }
        for _ in 0..4 {
            both(c, &read(r), seed);
        }
        c.query(end);
        for _ in 0..4 {
            both(c, &read(r), seed);
        }
    }
}

#[test]
fn divided_tables_answer_as_whole_ones() {
    check(&server::start(Settings::default()));
}

#[test]
fn so_do_those_in_files() {
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 256 << 10;
    check(&server::start_on(
        server::over_files(store),
        Settings::default(),
    ));
}

/// A write comes to a partition that is defined anew while it waits for it. If it wrote nothing before that
/// it begins again with the new definition; else it fails, and leaves nothing behind (OQ-102).
#[test]
fn a_write_that_a_definition_overtakes_begins_again_or_fails() {
    let s = server::start(Settings::default());
    let [mut one, mut other] = [login(&s), login(&s)];
    done(
        &mut one,
        "create table p (a int, b int) partition by hash (a)",
    );
    for r in 0..2 {
        let of = format!("partition of p for values with (modulus 2, remainder {r})");
        done(&mut one, &format!("create table p{r} {of}"));
    }
    done(&mut other, "set enable_seqscan = off");
    // Many more than are written at once, those of the first partition first or last.
    let write = |order: &str| {
        let rows = "select i, i % 100 from generate_series(1, 20000) i";
        format!(
            "insert into p {rows} order by satisfies_hash_partition('p'::regclass, 2, 0, i) {order}"
        )
    };
    for (order, went) in [("", false), ("desc", true)] {
        done(&mut one, "begin");
        done(&mut one, "create index on p0 (b)");
        let sql = write(order);
        other.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
        assert!(!other.answers(Duration::from_millis(500)), "it waits");
        done(&mut one, "commit");
        let told = other.until_ready().join(";");
        assert_eq!(told.contains("done INSERT 0 20000"), went, "{told}");
        assert_eq!(told.contains("C 40001"), !went, "{told}");
        let both = answer(
            &mut other,
            "select count(*) from p union all select count(*) from p0 where b >= 0",
        );
        let (all, of_index) = match went {
            true => (20_000, "select count(*) from p0 where b + 0 >= 0"),
            false => (0, "select 0"),
        };
        let first = answer(&mut other, of_index)[0].clone();
        assert_eq!(both, [format!("row {all}"), first, "done SELECT 2".into()]);
    }
}

/// What one plan for all partitions cannot have is refused (OQ-102), where Postgres attaches the table.
#[test]
fn a_table_that_is_unlike_is_not_attached() {
    let s = server::start(Settings::default());
    let c = &mut login(&s);
    done(
        c,
        "create table p (a int not null, b text) partition by hash (a)",
    );
    let whole = "for values with (modulus 1, remainder 0)";
    let columns = "a int not null, b text";
    let gone = "a int not null, gone int, b text";
    let moved = "attaching a table that had columns the partitioned table never had, while";
    for (columns, then, why) in [
        (
            "b text, a int not null",
            "",
            "attaching a table with its columns in another order",
        ),
        (
            "a int not null, b text not null",
            "",
            "attaching a table with a NOT NULL column that is not so in the partitioned table",
        ),
        (
            "a int primary key, b text",
            "",
            "attaching a table with a primary key that the partitioned table lacks",
        ),
        (
            "a int not null, b text, check (a > 0)",
            "",
            "attaching a table with a CHECK constraint that the partitioned table lacks",
        ),
        (
            "a int not null unique, b text",
            "create table other (a int references q (a))",
            "attaching a table with rows that a foreign key refers to",
        ),
        (
            gone,
            "create view v as select b from q",
            &format!("{moved} a view reads one of its columns"),
        ),
        (
            gone,
            "comment on column q.b is 'x'",
            &format!("{moved} a comment is on one of its columns"),
        ),
        (
            "a serial not null, gone int, b text",
            "",
            &format!("{moved} a sequence belongs to one of its columns"),
        ),
        (gone, "create index on q using gin (b gin_words_ops)", ""),
        (
            columns,
            "comment on column q.b is 'x'; create view v as select b from q",
            "",
        ),
    ] {
        done(c, "begin");
        done(c, &format!("create table q ({columns})"));
        done(c, "insert into q (a, b) values (1, 'one')");
        if columns.contains("gone") {
            done(c, "alter table q drop column gone");
        }
        let mut made = !why.is_empty() || !then.contains("gin");
        for sql in then.split("; ").filter(|t| !t.is_empty()) {
            made = c.query(sql).iter().any(|l| l.starts_with("done"));
        }
        if made {
            let a = c.query(&format!("alter table p attach partition q {whole}"));
            match why {
                "" => {
                    assert_eq!(a, ["done ALTER TABLE", "ready T"], "{columns}");
                    let rows = answer(c, "select * from p");
                    assert_eq!(rows, ["row 1 | one", "done SELECT 1"], "{columns}");
                }
                why => {
                    let e = format!("error | S ERROR | C 0A000 | M {why} is not supported");
                    assert_eq!(a[0], e, "{columns}");
                }
            }
        }
        done(c, "rollback");
    }
    // A partition of a table that is divided again.
    done(
        c,
        "create table q (a int not null, b text) partition by hash (a)",
    );
    let a = c.query(&format!("alter table p attach partition q {whole}"));
    let e = "error | S ERROR | C 0A000 | M attaching a table with partitions of its own is not supported";
    assert_eq!(a[0], e);
}

/// Until each partition has said so itself, the key that `ALTER TABLE ONLY` gave their parent holds for them
/// without a name: it finds rows, refuses a second one, and goes with a partition that is detached.
#[test]
fn a_key_of_the_parent_alone_holds_for_its_partitions() {
    let s = server::start(Settings::default());
    let c = &mut login(&s);
    done(
        c,
        "create table p (a int not null, b int) partition by hash (a)",
    );
    for r in 0..2 {
        let of = format!("partition of p for values with (modulus 2, remainder {r})");
        done(c, &format!("create table p{r} {of}"));
    }
    done(
        c,
        "insert into p select i, i from generate_series(1, 100) i",
    );
    done(c, "create index on p (b)");
    done(c, "alter table only p add constraint k primary key (a)");
    let first = answer(c, "select min(a) from p1")[0].replace("row ", "");
    let again = format!("insert into p values ({first}, 0)");
    assert_eq!(answer(c, &again), ["23505"]);
    let find = format!("select b from p where a = {first}");
    assert_eq!(answer(c, &find)[0], format!("row {first}"));
    let named =
        "select conname from pg_constraint where contype = 'p' and conrelid >= 16384 order by 1";
    assert_eq!(answer(c, named), ["row k", "done SELECT 1"]);
    // Another one than the parent's.
    let other = "alter table p0 add primary key (b, a)";
    assert_eq!(answer(c, other), ["0A000"]);
    done(c, "alter table p0 add constraint k0 primary key (a)");
    assert_eq!(answer(c, "alter table p0 add primary key (a)"), ["42P16"]);
    // It is not a part of the parent's yet.
    assert_eq!(answer(c, "alter table p drop constraint k"), ["0A000"]);
    done(c, "begin");
    done(c, "alter table p detach partition p1");
    done(c, &again.replace("into p ", "into p1 "));
    let both = format!("select count(*) from p1 where a = {first}");
    assert_eq!(answer(c, &both)[0], "row 2");
    done(c, "rollback");
    assert_eq!(answer(c, &again.replace("into p ", "into p1 ")), ["23505"]);
    done(c, "alter index k attach partition k0");
    let valid = "select indisvalid from pg_index where indexrelid = 'k'::regclass";
    assert_eq!(answer(c, valid)[0], "row f");
    done(c, "alter table p1 add constraint k1 primary key (a)");
    done(c, "alter index k attach partition k1");
    assert_eq!(answer(c, valid)[0], "row t");
    done(c, "alter table p drop constraint k");
    assert_eq!(answer(c, named), ["done SELECT 0"]);
    done(c, &again);
    // And where only the parent ever had it.
    done(c, &format!("delete from p where a = {first}"));
    done(c, "alter table only p add constraint k primary key (a)");
    done(c, "alter table p drop constraint k");
    done(c, &again);
    done(c, &again);
    let twice = format!("select count(*) from p where a = {first}");
    assert_eq!(answer(c, &twice)[0], "row 2");
    assert_eq!(
        answer(c, "alter table only p add primary key (a)"),
        ["23505"]
    );
}

/// A snapshot from before an index was whole does not read by it, nor by one that a partition got when it was
/// attached.
#[test]
fn an_older_snapshot_does_not_read_by_an_index_that_was_not_whole() {
    let s = server::start(Settings::default());
    let [mut one, mut other] = [login(&s), login(&s)];
    let c = &mut one;
    done(
        c,
        "create table p (a int not null, b int not null) partition by hash (a)",
    );
    done(c, "create table p0 (a int not null, b int)");
    let of = "for values with (modulus 1, remainder 0)";
    done(c, "create index i on p (b)");
    done(
        c,
        "insert into p0 select i, i from generate_series(1, 2000) i",
    );
    done(&mut other, "begin isolation level repeatable read");
    done(&mut other, "select 1");
    done(c, "delete from p0 where a % 2 = 0");
    done(c, "alter table p0 alter b set not null");
    done(c, &format!("alter table p attach partition p0 {of}"));
    done(&mut other, "set local enable_seqscan = off");
    let sql = "select count(*), count(b), min(b) from p where b between 1 and 100";
    assert_eq!(answer(&mut other, sql)[0], "row 100 | 100 | 1");
    done(&mut other, "commit");
    assert_eq!(answer(&mut other, sql)[0], "row 50 | 50 | 1");
}

/// Rows in the way that have no room are looked at with the next ones, whichever partition they are of.
#[test]
fn an_upsert_of_wide_rows_finds_those_of_each_partition() {
    let s = server::start(Settings::default());
    let c = &mut login(&s);
    done(
        c,
        "create table p (a int primary key, b text) partition by hash (a)",
    );
    for r in 0..2 {
        let of = format!("partition of p for values with (modulus 2, remainder {r})");
        done(c, &format!("create table p{r} {of}"));
    }
    let wide = "(select string_agg(md5((i * 1000 + j)::text), '') from generate_series(1, 400) j)";
    done(
        c,
        &format!("insert into p select i, {wide} from generate_series(1, 200) i"),
    );
    let order = "order by satisfies_hash_partition('p'::regclass, 2, 0, i) desc, i";
    let upsert = "on conflict (a) do update set b = left(p.b, 5) || excluded.b";
    done(
        c,
        &format!("insert into p select i, 'new' from generate_series(1, 220) i {order} {upsert}"),
    );
    let sql = "select count(*), sum(length(b)) from p";
    assert_eq!(answer(c, sql)[0], "row 220 | 1660");
}

/// What a read holds of each partition is the statement's memory: with too many it fails.
#[test]
fn a_merge_of_many_partitions_counts_what_it_holds() {
    let mut over = Vec::new();
    for query_memory in [2 << 20, 64 << 20] {
        let s = server::start(Settings {
            query_memory,
            ..Settings::default()
        });
        let c = &mut login(&s);
        done(
            c,
            "create table p (a int primary key, b text) partition by hash (a)",
        );
        for r in 0..48 {
            let of = format!("partition of p for values with (modulus 48, remainder {r})");
            done(c, &format!("create table p{r} {of}"));
        }
        let rows = "select i, repeat('x', 900) from generate_series(1, 7000) i";
        for from in 0..7 {
            let of = format!("where i / 1000 = {from}");
            done(c, &format!("insert into p {rows} {of}"));
        }
        done(c, "set enable_sort = off");
        let a = c.query("select a, length(b) from p order by a");
        let last = a.iter().rfind(|l| !l.starts_with("ready")).unwrap();
        over.push(last.split(" | M").next().unwrap().to_string());
    }
    assert_eq!(over, ["error | S ERROR | C 53200", "done SELECT 6999"]);
}
