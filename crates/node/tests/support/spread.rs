//! A database over three groups of one node each, with a table of every kind.

use std::time::Duration;

use crate::client::Client;
use crate::nodes::Nodes;

/// How many rows each table has.
pub const ROWS: u64 = 3_000;

pub fn done(c: &mut Client, sql: &str) -> Vec<String> {
    let answer = c.query(sql);
    assert!(
        answer.iter().any(|l| l.starts_with("done")),
        "{sql}: {answer:?}"
    );
    answer
}

/// Three nodes that each lead one group, `with` what else is said of them.
pub fn groups(name: &str, with: impl FnOnce(&mut Nodes)) -> Nodes {
    let mut nodes = Nodes::new(name, 3);
    let (places, _) = nodes.files.text.split_once("group").unwrap();
    nodes.files.text = format!("{places}group 1 1\ngroup 2 2\ngroup 3 3\nmax_offset 5000\n");
    std::fs::write(nodes.files.path("cluster"), &nodes.files.text).unwrap();
    nodes.clock_error = Some(Duration::from_micros(500));
    with(&mut nodes);
    (1..=3).for_each(|n| nodes.start(n));
    (1..=3).for_each(|g| assert_eq!(nodes.leader_of(g), g));
    let sql = "create database o with spread = true anchor = 1";
    done(&mut nodes.client(1), sql);
    nodes
}

/// `t` and `s` divided alike by `a` into six, `v` into three by `id`, `r` with a copy in each group, `g` in
/// group 2 and `h` at hand; with no row.
pub fn define(c: &mut Client) {
    let columns = "id int, a int, b text, c numeric, d bigint, primary key (a, id)";
    for (t, by, n) in [("t", "a", 6), ("s", "a", 6), ("v", "id", 3)] {
        done(
            c,
            &format!("create table {t} ({columns}) partition by hash ({by})"),
        );
        for i in 0..n {
            let of = format!("partition of {t} for values with (modulus {n}, remainder {i})");
            done(c, &format!("create table {t}{i} {of}"));
        }
    }
    for (t, with) in [
        ("r", "pscale.replicate = 'all_groups'"),
        ("g", "pscale.group = 2"),
        ("h", "pscale.group = 1"),
    ] {
        done(c, &format!("create table {t} ({columns}) with ({with})"));
    }
}

const TABLES: [&str; 6] = ["t", "s", "v", "r", "g", "h"];

/// Rows in each, those of the tables other than `t` being fewer.
pub fn fill(c: &mut Client) {
    for t in TABLES {
        done(c, &format!("create index on {t} (b, c)"));
    }
    rows(c, ROWS);
}

fn rows(c: &mut Client, most: u64) {
    for (i, t) in TABLES.into_iter().enumerate() {
        let values = format!(
            "i, i * 7919 % 211 - 3, case when i % 9 > 0 then 'b' || i % 40 end, i % 17 / 4.0, i * {i}"
        );
        let of = format!(
            "generate_series(1, {}) i",
            most / if i == 0 { 1 } else { 5 }
        );
        done(c, &format!("insert into {t} select {values} from {of}"));
    }
}

/// The same rows again, which with their entries lie under other numbers than those that the tables were made with.
#[allow(dead_code)]
pub fn fill_anew(c: &mut Client) {
    let gone = format!("truncate {}", TABLES.join(", "));
    done(c, &gone);
    rows(c, 6 * ROWS);
    done(c, &gone);
    rows(c, ROWS);
}
