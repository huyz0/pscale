//! Definitions in a database spread over the groups of three nodes, among random writers: the
//! catalog lies in one group and the tables in all of them.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "../../gateway/tests/support/ddl.rs"]
mod ddl;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use std::sync::atomic::{AtomicU32, Ordering};

use nodes::Nodes;

/// SERIALIZABLE is refused over several groups.
const LEVELS: &[&str] = &["read committed", "repeatable read"];

fn start() -> (String, Nodes) {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let nodes = Nodes::spread(&format!("ddl{n}"));
    // The next table lies in another group each time.
    for i in 0..n % 3 {
        let sql = format!("create table before{i} (k int)");
        let answer = nodes.client_of(1, "o").query(&sql);
        assert_eq!(answer[0], "done CREATE TABLE");
    }
    (nodes.address(1), nodes)
}

#[test]
fn an_index_made_among_writers_holds_exactly_the_tables_rows() {
    ddl::an_index_made_among_writers_holds_exactly_the_tables_rows(LEVELS, start);
}

#[test]
fn a_table_replaced_by_one_commit_is_never_missing_or_empty() {
    ddl::a_table_replaced_by_one_commit_is_never_missing_or_empty(start);
}

#[test]
fn of_those_who_create_one_name_one_does() {
    // A group whose leader is lost, or slow to answer, has the others roll back.
    ddl::of_those_who_create_one_name_one_does(&["40001"], start);
}
