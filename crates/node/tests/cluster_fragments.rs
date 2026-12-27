//! Parts of plans that run on the nodes where the rows are: what they send, what they take, and how they end.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/spread.rs"]
mod spread;

use std::time::{Duration, Instant};

use client::Client;
use nodes::Nodes;
use spread::{define, done, fill, groups};

fn filled(name: &str, with: impl FnOnce(&mut Nodes)) -> (Nodes, Client) {
    let nodes = groups(name, with);
    let mut c = nodes.client_of(1, "o");
    define(&mut c);
    fill(&mut c);
    (nodes, c)
}

fn begun(nodes: &Nodes) -> u64 {
    nodes.up.values().map(|n| n.0.ran().begun()).sum()
}

fn sent(nodes: &Nodes) -> u64 {
    nodes.up.values().map(|n| n.0.ran().sent()).sum()
}

fn going(nodes: &Nodes) -> usize {
    nodes.up.values().map(|n| n.0.ran().going()).sum()
}

/// Waits until `is` holds, which it must soon.
fn until(what: &str, is: impl Fn() -> bool) {
    let start = Instant::now();
    while !is() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// AC-116: each kind of part sends what it gives, and not its tables.
#[test]
fn a_part_sends_its_result() {
    let (nodes, mut c) = filled("fragments_sent", |_| {});
    let c = &mut c;
    done(c, "update t set b = b || repeat('x', 300)");
    let mut sends = |sql: &str| {
        let (n, bytes) = (begun(&nodes), sent(&nodes));
        done(c, sql);
        assert_eq!(begun(&nodes) - n, 2, "{sql}");
        sent(&nodes) - bytes
    };
    let table = sends("select * from t");
    assert!(table > 400_000, "{table}");
    for (sql, most) in [
        ("select * from t where id % 500 = 1", 4_000),
        ("select a + id from t", 40_000),
        ("select count(*), avg(c), max(b) from t", 2_000),
        ("select a % 3, count(*) from t group by 1", 1_000),
        ("select * from t order by b, a, id limit 3", 4_000),
        ("select id from t limit 3", 20_000),
        ("select count(*) from t join s using (a, id)", 200),
        (
            "select count(*) from t join r using (a) where r.id < 9",
            200,
        ),
    ] {
        let bytes = sends(sql);
        assert!(bytes < most, "{sql}: {bytes}");
    }
}

/// AC-117.
#[test]
fn a_part_takes_no_more_than_its_statement_may() {
    let (nodes, mut c) = filled("fragments_memory", |n| n.query_memory = Some(2 << 20));
    let c = &mut c;
    done(
        c,
        "create table w (a int primary key, b text) partition by hash (a)",
    );
    for i in 0..3 {
        let of = format!("partition of w for values with (modulus 3, remainder {i})");
        done(c, &format!("create table w{i} {of}"));
    }
    for i in 0..10 {
        let rows = format!("generate_series({}, {}) i", i * 1000, i * 1000 + 999);
        done(
            c,
            &format!("insert into w select i, repeat('y', 1000) || i from {rows}"),
        );
    }
    for sql in [
        "select count(*) from (select distinct b from w) q",
        "select a, b from w order by b",
    ] {
        let answer = c.query(sql);
        let e = answer.iter().find(|l| l.starts_with("error")).unwrap();
        assert!(e.contains("C 53200"), "{sql}: {e}");
        // Nobody else fails for it, and nothing is kept.
        assert_eq!(
            done(c, "select count(*), max(length(b)) from w")[1],
            "row 10000 | 1004"
        );
        until("all are over", || going(&nodes) == 0);
    }
}

/// Starts `sql`, whose parts run for very long, and waits for them.
fn runs(nodes: &Nodes, c: &mut Client, sql: &str) {
    c.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
    until("two run", || going(nodes) == 2);
    assert!(!c.answers(Duration::from_millis(50)));
}

/// AC-118: whoever stops waiting for a part stops it.
#[test]
fn a_part_ends_with_its_statement() {
    let (nodes, mut c) = filled("fragments_ends", |_| {});
    let c = &mut c;
    done(
        c,
        "insert into s select id + 1000, 7, b, c, d from t where id < 400",
    );
    let long = "select count(*) from s x, s y, s z where x.a = y.a and y.a = z.a and x.b < y.b || z.b || x.b";
    // A cancel.
    runs(&nodes, c, long);
    c.cancel();
    let told = c.until_ready().join(";");
    assert!(told.contains("C 57014"), "{told}");
    until("a cancel", || going(&nodes) == 0);
    // A timeout.
    done(c, "set statement_timeout = '300ms'");
    let told = c.query(long).join(";");
    assert!(told.contains("C 57014"), "{told}");
    until("a timeout", || going(&nodes) == 0);
    done(c, "set statement_timeout = 0");
    // A limit that is reached.
    done(c, "select * from t limit 1");
    until("a limit", || going(&nodes) == 0);
    // A cursor that is closed, with most of its rows.
    done(c, "begin");
    done(
        c,
        "declare d cursor for select x.*, y.* from s x join s y using (a)",
    );
    done(c, "fetch 1 from d");
    until("a part runs", || going(&nodes) > 0);
    done(c, "close d");
    until("a cursor", || going(&nodes) == 0);
    done(c, "commit");
    // A client that goes away, noticed as Postgres does: when its session waits for it.
    let mut other = nodes.client_of(1, "o");
    done(&mut other, "begin");
    done(
        &mut other,
        "declare d cursor for select x.*, y.* from s x join s y using (a)",
    );
    done(&mut other, "fetch 1 from d");
    until("a part runs", || going(&nodes) > 0);
    drop(other);
    until("a client", || going(&nodes) == 0);
}

/// AC-118: a part whose node is gone fails its transaction, which may be tried again.
#[test]
fn a_part_whose_node_is_gone_fails() {
    let (mut nodes, mut c) = filled("fragments_gone", |_| {});
    let c = &mut c;
    done(
        c,
        "create table far (id int primary key) with (pscale.group = 3)",
    );
    done(c, "insert into far select id from t");
    let long = "select count(*) from far x, far y, far z where x.id + y.id < z.id";
    c.send(b'Q', &[long.as_bytes(), b"\0"].concat());
    until("one runs", || going(&nodes) == 1);
    nodes.stop(3);
    let told = c.until_ready().join(";");
    assert!(told.contains("C 40001"), "{told}");
    assert_eq!(done(c, "select count(*) from g")[1], "row 600");
}

/// AC-119: what fails in a part is told as if it had failed here.
#[test]
fn an_error_of_a_part_is_the_statements() {
    let (nodes, mut c) = filled("fragments_errors", |_| {});
    let c = &mut c;
    done(c, "create table far (a int) with (pscale.group = 3)");
    done(c, "insert into far select a from t");
    let mut failed = 0;
    for sql in [
        "select 100 / (a - 5) from t",
        "select sum(100 / (a - 5)) from t",
        "select count(*) from t where 100 / (a - 5) = 1",
        "select b::int from t where b is not null",
        "select a::smallint * 30000::smallint from t where a > 100",
        "select (b || '-')::date from t where id = 4",
        "select max(s.d * 9223372036854775807) from t join s using (a)",
        "select 100 / (a - 5) from t where a <> 5",
        "select 100 / (a - 5) from t where a > 5 order by 1, id limit 3",
        "select 100 / (r.a - 5) from t left join r on r.id = t.id and r.a > 5 order by 1 limit 3",
        "select case when a = 5 then 0 else 100 / (a - 5) end from t order by b, id limit 9",
        "select 100 / (a - 5) from far",
        "select max(a * 2147483647) from far where a > 1",
    ] {
        let n = begun(&nodes);
        done(c, "set pscale.fragments = on");
        let mut there = c.query(sql);
        let e = |a: &[String]| a.iter().find(|l| l.starts_with("error")).cloned();
        // What fails here may do so before another node has begun.
        if e(&there).is_none() || sql.contains("from far") {
            assert!(begun(&nodes) > n, "{sql}");
        }
        done(c, "set pscale.fragments = off");
        let mut here = c.query(sql);
        match (e(&there), e(&here)) {
            (None, None) => {
                there.sort_unstable();
                here.sort_unstable();
                assert_eq!(there, here, "{sql}");
            }
            (a, b) => {
                assert_eq!(a, b, "{sql}");
                failed += 1;
            }
        }
    }
    assert_eq!(failed, 9);
}
