//! `REFRESH MATERIALIZED VIEW` beside writers and readers in a database spread over groups: the rows lie
//! in one, and the catalog in another.

#[path = "../../gateway/tests/support/altered.rs"]
#[allow(dead_code)]
mod altered;
#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "../../gateway/tests/support/refreshed.rs"]
mod refreshed;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;

use nodes::Nodes;

#[test]
fn no_refresh_is_seen_in_part_over_groups() {
    let nodes = Nodes::spread("refreshed");
    let all = (0..6).map(|i| nodes.client_of(i % 3 + 1, "o")).collect();
    refreshed::no_refresh_is_seen_in_part(all, "with (pscale.group = 3)", 1500, 10);
}
