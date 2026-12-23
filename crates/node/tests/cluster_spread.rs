//! A spread database whose tables lie in the groups of three nodes, one after another: what is
//! recorded of Postgres holds wherever a table lies.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "../../gateway/tests/support/regress.rs"]
mod files;
#[path = "../../gateway/tests/regress/names.rs"]
mod names;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "../../gateway/tests/support/oracle.rs"]
mod oracle;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "../../gateway/tests/support/script.rs"]
#[allow(dead_code)]
mod script;
#[path = "../../gateway/tests/support/spec.rs"]
mod spec;
#[path = "../../gateway/tests/support/specs.rs"]
mod specs;
#[path = "../../gateway/tests/regress/split.rs"]
mod split;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use nodes::Nodes;

/// The one thing that several groups cannot do yet: OQ-65.
const REFUSED: specs::Refused = specs::Refused {
    says: "SERIALIZABLE is not supported for a transaction over several groups",
    by: &[
        ("predicate-lock-hot-tuple", 1),
        ("project-manager", 20),
        ("read-only-anomaly-2", 1),
        ("read-write-unique", 1),
        ("read-write-unique-2", 1),
        ("read-write-unique-4", 2),
        ("receipt-report", 210),
        ("referential-integrity", 35),
        ("simple-write-skew", 4),
        ("temporal-range-integrity", 20),
        ("total-cash", 13),
        ("two-ids", 90),
        ("update-conflict-out", 2),
    ],
};

/// A server of its own, and one of its nodes.
fn start() -> (String, Nodes) {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let nodes = Nodes::spread(&format!("spread{n}"));
    (nodes.address(1 + u64::from(n % 3)), nodes)
}

#[test]
fn sessions_answer_as_postgres_does() {
    let more = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/spread/differences.toml");
    oracle::all_answer_as_recorded(4, Some(&more), start);
}

#[test]
fn the_specs_answer_as_postgres_does() {
    specs::all_answer_as_recorded(Some(&REFUSED), start);
}

#[test]
fn the_files_answer_as_postgres_does() {
    // Two of its statements are refused so.
    files::all_answer_as_recorded(&[("transactions", "371\t32")], start);
}
