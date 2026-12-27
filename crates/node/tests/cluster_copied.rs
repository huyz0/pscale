//! A spread database each of whose tables has a copy in every group of three nodes (decision OQ-103): what
//! is recorded of Postgres holds for them too.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "spread/excused.rs"]
mod excused;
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
#[path = "../../gateway/tests/support/steady.rs"]
mod steady;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use client::Client;
use nodes::Nodes;
use pscale_catalog::Unnamed;

impl steady::Served for Nodes {
    fn led(&self) -> Vec<(u64, u64, u64)> {
        Nodes::led(self)
    }
}

/// How many write at once.
const WRITERS: usize = 4;

fn start() -> (String, Nodes) {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let nodes = Nodes::spread_with(&format!("copied{n}"), None, Unnamed::Everywhere);
    (nodes.address(1 + u64::from(n % 3)), nodes)
}

/// Those that attach a table, which one with copies cannot be; and two whose statements keep cores busy for
/// long, which on a loaded machine can cost a leader its term.
const NOT: &[&str] = &[
    "attached",
    "attached_random",
    "dumped",
    "filled_large",
    "partitions_alone",
    "partitions_edges",
    "views_many",
];

#[test]
fn sessions_answer_as_postgres_does() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/spread");
    let more = ["differences.toml", "copied.toml"].map(|f| dir.join(f));
    let of = oracle::Of {
        at_once: 4,
        more: &more.each_ref().map(|p| &**p),
        without: NOT,
        gathers: true,
        ..Default::default()
    };
    oracle::all_answer_as_recorded(&of, start);
}

#[test]
fn the_specs_answer_as_postgres_does() {
    let excused = specs::Excused {
        // They attach tables.
        not: &["parts-attached", "parts-merged"],
        ..excused::OTHERWISE
    };
    specs::all_answer_as_recorded(Some(&excused), start);
}

#[test]
fn the_files_answer_as_postgres_does() {
    // An index of a table with copies is built in one transaction, so one that fails leaves nothing to drop.
    let known = [(
        "create_index:275",
        "no index that is not valid is left behind (OQ-113)",
    )];
    files::all_answer_as_recorded(&known, &[("create_index", "330\t121")], start);
}

/// A write that cannot reach a copy fails: what is answered as written is there, whichever node is gone.
#[test]
fn what_is_said_to_be_written_is() {
    let nodes = &mut Nodes::spread_with("copied_lost", None, Unnamed::Everywhere);
    let home = nodes.leader_of(1);
    let mut c = nodes.client_of(home, "o");
    c.query("create table t (id int primary key)");
    let over = AtomicBool::new(false);
    let write = &|mut c: Client, of: usize| {
        let mut kept = Vec::new();
        for id in (of..).step_by(WRITERS) {
            if over.load(Ordering::Relaxed) {
                break;
            }
            let said = c.query(&format!("insert into t values ({id})"));
            if said[0] == "done INSERT 0 1" {
                kept.push(format!("row {id}"));
            }
        }
        kept
    };
    let kept = std::thread::scope(|s| {
        // The writes go on while nodes go, so some of them are on their way then.
        let clients = (0..WRITERS).map(|n| (n, nodes.client_of(home, "o")));
        let writers = clients.map(|(n, c)| s.spawn(move || write(c, n)));
        let writers: Vec<_> = writers.collect();
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(50));
            let gone = [2, 3].map(|g| nodes.leader_of(g));
            if let Some(gone) = gone.into_iter().find(|n| *n != home) {
                nodes.stop(gone);
                nodes.leader_of(2);
                nodes.leader_of(3);
                nodes.start(gone);
            }
        }
        over.store(true, Ordering::Relaxed);
        let kept = writers.into_iter().map(|w| w.join().unwrap());
        kept.collect::<Vec<_>>().concat()
    });
    let there: BTreeSet<_> = c.query("select id from t").into_iter().collect();
    let lost: Vec<_> = kept.iter().filter(|k| !there.contains(*k)).collect();
    assert!(lost.is_empty(), "{lost:?}");
}
