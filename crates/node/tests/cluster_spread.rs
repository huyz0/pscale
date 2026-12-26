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

use client::Client;
use nodes::Nodes;

/// At SERIALIZABLE a transaction over several groups learns at `COMMIT` that it cannot go on, and which
/// of two that is may be the other (OQ-79): some order of those that committed gives what they saw.
const OTHERWISE: specs::Excused = specs::Excused {
    by: &[
        ("classroom-scheduling", 6),
        ("insert-conflict-serializable", 1),
        ("matview-first-rows", 1),
        ("parts-moved-nothing-snapshot", 4),
        ("project-manager", 6),
        ("read-only-anomaly-2", 2),
        ("read-write-unique-4", 2),
        ("receipt-report", 66),
        ("referential-integrity", 13),
        ("temporal-range-integrity", 6),
        ("total-cash", 6),
        ("two-ids", 14),
        ("update-conflict-out", 2),
        ("upsert-free-key", 2),
    ],
    // One transaction read what the next deletes, and has just committed: where it only read, that may not be
    // known yet, and the next one is refused for it.
    up_to: &[("keys-left-serializable", 2)],
    check: spec::orders::some_order_gives,
};

/// A server of its own, and one of its nodes.
fn start() -> (String, Nodes) {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let nodes = Nodes::spread(&format!("spread{n}"));
    (nodes.address(1 + u64::from(n % 3)), nodes)
}

/// Search indexes are made only where the catalog lies, which `indexes`, `gin` and `ranked` are
/// about: those run on three nodes in `cluster_sessions.rs`. The statements of `views_many` keep a core busy for long.
#[test]
fn sessions_answer_as_postgres_does() {
    let more = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/spread/differences.toml");
    oracle::all_answer_as_recorded(
        4,
        Some(&more),
        &[
            "indexes",
            "gin",
            "gin_alters",
            "ranked",
            "dumped",
            "views_many",
        ],
        start,
    );
}

#[test]
fn the_specs_answer_as_postgres_does() {
    specs::all_answer_as_recorded(Some(&OTHERWISE), start);
}

#[test]
fn the_files_answer_as_postgres_does() {
    // These make search indexes, and a table that lies elsewhere gets none.
    let fewer = [
        ("pgvector_hnsw_vector", "46\t15"),
        ("pgvector_ivfflat_vector", "36\t15"),
        ("tsearch", "375\t17"),
    ];
    files::all_answer_as_recorded(&fewer, start);
}

/// What is wrong with the statement is said first, as where the index could be made.
#[test]
fn a_table_elsewhere_gets_no_search_index() {
    let (addr, _nodes) = start();
    let mut c = Client::login(&addr, &[("database", "o")]).unwrap();
    let mut refused = 0;
    c.query("create extension vector");
    for i in 0..3 {
        c.query(&format!("create table t{i} (v vector(3), w vector)"));
    }
    for i in 0..3 {
        let on = format!("create index i{i} on t{i} using hnsw");
        let a = c.query(&format!("{on} (w vector_l2_ops)"));
        assert_eq!(
            a[0],
            "error | S ERROR | C 22023 | M column does not have dimensions"
        );
        let a = c.query(&format!("{on} (v vector_l2_ops)"));
        if a[0] != "done CREATE INDEX" {
            let e =
                "a search index on a table outside its database's anchor group is not supported";
            assert_eq!(a[0], format!("error | S ERROR | C 0A000 | M {e}"));
            refused += 1;
            // Nor does it leave its name behind.
            assert!(c.query(&format!("drop index i{i}"))[0].contains("C 42704"));
        }
    }
    assert_eq!(refused, 2);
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
