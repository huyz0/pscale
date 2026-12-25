//! `ALTER TABLE` beside writers in a database spread over groups: the table's rows and its lock lie
//! in one group, and the catalog in another.

#[path = "../../gateway/tests/support/altered.rs"]
#[allow(dead_code)]
mod altered;
#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "../../gateway/tests/support/rewritten.rs"]
mod rewritten;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use client::Client;
use nodes::Nodes;

/// Sessions at every node in turn.
fn sessions(nodes: &Nodes, n: u64) -> Vec<Client> {
    (0..n).map(|i| nodes.client_of(i % 3 + 1, "o")).collect()
}

#[test]
fn no_row_slips_past_a_constraint_over_groups() {
    let nodes = Nodes::spread("altered-rows");
    let with = "with (pscale.group = 3)";
    altered::no_row_slips_past_a_constraint(sessions(&nodes, 5), with, 8);
}

#[test]
fn no_value_moves_over_groups() {
    let nodes = Nodes::spread("altered-columns");
    let with = "with (pscale.group = 3)";
    altered::no_value_moves_when_a_column_changes(sessions(&nodes, 4), with, 12);
}

#[test]
fn every_row_has_an_added_column_over_groups() {
    let nodes = Nodes::spread("altered-added");
    let with = "with (pscale.group = 3)";
    altered::every_row_has_an_added_column(sessions(&nodes, 4), with, 10);
}

#[test]
fn no_row_is_lost_or_doubled_over_groups() {
    let nodes = Nodes::spread("altered-rewritten");
    let with = "with (pscale.group = 3)";
    rewritten::no_row_is_lost_or_doubled(sessions(&nodes, 4), with, 5);
}
