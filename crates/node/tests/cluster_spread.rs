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

/// At SERIALIZABLE a transaction over several groups learns at `COMMIT` that it cannot go on, and which
/// of two that is may be the other (OQ-79): some order of those that committed gives what they saw.
const OTHERWISE: specs::Excused = specs::Excused {
    by: &[
        ("project-manager", 6),
        ("read-only-anomaly-2", 2),
        ("read-write-unique-4", 2),
        ("receipt-report", 66),
        ("referential-integrity", 13),
        ("temporal-range-integrity", 6),
        ("total-cash", 6),
        ("two-ids", 14),
        ("update-conflict-out", 2),
    ],
    check: spec::orders::some_order_gives,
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
    specs::all_answer_as_recorded(Some(&OTHERWISE), start);
}

#[test]
fn the_files_answer_as_postgres_does() {
    files::all_answer_as_recorded(&[], start);
}

/// Under a lower level both of a write skew commit, and no order gives that.
#[test]
fn an_answer_of_no_order_is_found() {
    let text = std::fs::read_to_string(specs::dir().join("specs/simple-write-skew.spec")).unwrap();
    let lower = text.replace("SERIALIZABLE;", "REPEATABLE READ;");
    assert_ne!(lower, text);
    let (addr, _nodes) = start();
    let some_order = |text: &str, n| {
        let spec = spec::Spec::parse(text);
        let (ours, left) = spec::run_and(&addr, &spec, None, spec::orders::left);
        let lines = spec::permutations(&ours).nth(n).unwrap();
        let ran = spec::orders::Ran {
            which: n,
            lines,
            rows: &left[n],
        };
        spec::orders::some_order_gives(&addr, &spec, &ran)
    };
    // One after the other, and at the same time.
    assert_eq!(some_order(&lower, 0), Ok(()));
    assert!(
        some_order(&lower, 1)
            .unwrap_err()
            .starts_with("no order gives")
    );
    assert_eq!(some_order(&text, 1), Ok(()));
}
