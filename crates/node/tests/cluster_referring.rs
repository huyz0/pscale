//! Foreign keys in a database spread over groups: the rows that refer lie in one, those that they refer
//! to in another, and the catalog in a third.

#[path = "../../gateway/tests/support/altered.rs"]
#[allow(dead_code)]
mod altered;
#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "../../gateway/tests/support/referring.rs"]
mod referring;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use nodes::Nodes;

#[test]
fn no_reference_is_broken_over_groups() {
    let nodes = Nodes::spread("referring");
    let all = (0..6).map(|i| nodes.client_of(i % 3 + 1, "o")).collect();
    let with = [2, 3].map(|g| format!("with (pscale.group = {g})"));
    referring::no_reference_is_broken(all, with.each_ref().map(|w| &**w), 20);
}

/// What a session committed is there for its next statement, whichever nodes the two rows lie on.
#[test]
fn a_key_that_was_just_written_is_found() {
    let nodes = Nodes::spread("referring_next");
    let failed: Vec<String> = std::thread::scope(|s| {
        let run = |i: u64| {
            let mut c = nodes.client_of(i % 3 + 1, "o");
            s.spawn(move || {
                let (p, r) = (format!("p{i}"), format!("c{i}"));
                let [a, b] = [i % 3 + 1, (i / 3) % 3 + 1];
                let set = [
                    format!("create table {p} (id int primary key) with (pscale.group = {a})"),
                    format!("create table {r} (id int references {p}) with (pscale.group = {b})"),
                    format!("insert into {p} values (11), (12)"),
                ];
                for sql in set {
                    assert!(c.query(&sql).iter().any(|l| l.starts_with("done")), "{sql}");
                }
                let mut failed = Vec::new();
                for n in 0..40 {
                    let key = if n % 2 == 0 { 13 } else { 11 };
                    c.query(&format!("update {p} set id = 24 - id"));
                    let a = c.query(&format!("insert into {r} values ({key})"));
                    if !a.iter().any(|l| l.starts_with("done")) {
                        failed.push(format!("{i}, {n}: {a:?}"));
                    }
                    c.query(&format!("delete from {r}"));
                }
                failed
            })
        };
        let all: Vec<_> = (0..9).map(run).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(failed.is_empty(), "{failed:#?}");
}
