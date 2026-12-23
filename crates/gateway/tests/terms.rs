//! Leadership that goes to another node and comes back to the same process: what it counted and kept
//! of the databases before is not good any more.

#[path = "../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "../../store/tests/common/mod.rs"]
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cluster::World;
use pscale_catalog::Directory;
use pscale_crypto::{SecureRandom, SeededRandom};
use pscale_gateway::{Gateway, Settings};
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, logged_in, message, messages};
use pscale_wire::{CancelFlag, Connection, Flow, Service, Severity};

/// The same instant for all, so that what is counted from it is the same on every node.
struct Still;

impl Clock for Still {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(1_706_788_800_000_000_000)
    }
}

fn random() -> Box<dyn SecureRandom + Send> {
    Box::new(SeededRandom::new(Entropy::new(1)))
}

struct Client(Connection<Gateway>);

/// Lets `g` answer `sql`: the first column of the rows as text, or the error's fields.
async fn query(
    w: &mut World,
    g: &Gateway,
    c: &mut Client,
    sql: &str,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut rng = CountingRandom(0);
    c.0.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
    let flow = w.until(c.0.process(g, &mut rng, &mut out)).await.unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace('\0', " ");
    let mut rows = Vec::new();
    for (tag, body) in messages(&out) {
        match tag {
            b'E' => return Err(format!("{flow:?} {}", text(body))),
            b'D' => rows.push(text(&body[6..])),
            _ => {}
        }
    }
    assert_eq!(flow, Flow::Continue);
    Ok(rows)
}

/// Makes `leader` the only one that can lead, by cutting off whoever does instead.
fn give(w: &mut World, leader: u64) {
    for _ in 0..600 {
        let serving = w.serving(1);
        if serving == [leader] {
            w.net.lock().unwrap().alone.clear();
            return;
        }
        if let Some(&other) = serving.iter().find(|n| **n != leader) {
            w.net.lock().unwrap().alone = [other].into();
        }
        w.run(Duration::from_secs(1));
    }
    panic!("node {leader} never leads");
}

#[test]
fn a_leader_that_leads_again_knows_what_the_one_between_did() {
    common::run(async {
        let mut w = World::new(3, 3, 1);
        w.start_all();
        w.elect(1);
        let gateways: BTreeMap<u64, Gateway> = (1..=3)
            .map(|n| {
                let verifier = Verifier::from_password("p", b"0123456789abcdef", 4096);
                let users = BTreeMap::from([("ann".to_string(), verifier)]);
                let store = w.store(n, 1);
                let g = Gateway::new(store, Still, users, [7; 32], random, Settings::default());
                (n, g)
            })
            .collect();
        let mut rng = CountingRandom(0);
        let mut old: Option<Client> = None;
        for (round, leader) in [1, 2, 1].into_iter().enumerate() {
            give(&mut w, leader);
            let g = &gateways[&leader];
            // Back at the first, a session of its first term knows an old catalog: it ends.
            if round == 2 {
                let mut c = old.take().unwrap();
                let e = query(&mut w, g, &mut c, "select 1 from t0").await;
                let e = e.unwrap_err();
                assert!(e.starts_with("Close") && e.contains("57P03"), "{e}");
            }
            w.until(g.ensure_database("postgres")).await.unwrap();
            let mut c = Client(logged_in(g, &mut rng, "ann", "p"));
            if round == 0 {
                query(&mut w, g, &mut c, "create table kept (a int)")
                    .await
                    .unwrap();
            }
            for sql in [
                format!("create database d{round}"),
                format!("create table t{round} (a int primary key)"),
                format!("insert into t{round} values ({round})"),
                format!("insert into kept values ({round}), ({round})"),
            ] {
                query(&mut w, g, &mut c, &sql).await.expect(&sql);
            }
            // Tables of one id would show each other's rows.
            for before in 0..=round {
                let all = query(&mut w, g, &mut c, &format!("select a from t{before}")).await;
                assert_eq!(all.unwrap(), [before.to_string()]);
            }
            let kept = query(&mut w, g, &mut c, "select a from kept")
                .await
                .unwrap();
            assert_eq!(kept.len(), 2 * (round + 1), "a row id was given twice");
            if round == 0 {
                old = Some(c);
            }
        }
        let directory = Directory::open(w.store(1, 1)).await.unwrap();
        let mut ids = BTreeSet::new();
        for name in ["postgres", "d0", "d1", "d2"] {
            ids.insert(directory.find(name).await.unwrap().expect(name).id());
        }
        assert_eq!(ids.len(), 4, "a database id was given twice");
    });
}

#[test]
fn a_node_that_does_not_serve_names_the_one_that_does_but_not_itself() {
    common::run(async {
        let mut w = World::new(4, 3, 1);
        w.start_all();
        let leader = w.elect(1);
        w.run(Duration::from_secs(1));
        let startup = Startup {
            user: "ann".into(),
            database: "postgres".into(),
            ..Startup::default()
        };
        let refusal = |w: &World, n: u64| {
            let g = Gateway::new(
                w.store(n, 1),
                Still,
                BTreeMap::new(),
                [7; 32],
                random,
                Settings::default(),
            );
            let startup = startup.clone();
            async move {
                let e = g.open(&startup, 1, CancelFlag::new()).await.err().unwrap();
                assert_eq!((e.severity, &e.code), (Severity::Fatal, b"57P03"));
                e.hint.map(|h| h.to_string())
            }
        };
        let hint = Some(format!("Node {leader} serves the databases."));
        for n in (1..=3).filter(|n| *n != leader) {
            assert_eq!(refusal(&w, n).await, hint);
        }
        // Cut off, it leads for a while without its lease.
        w.net.lock().unwrap().alone.insert(leader);
        while w.store(leader, 1).serves() {
            w.step();
        }
        assert!(w.store(leader, 1).leads());
        assert_eq!(refusal(&w, leader).await, None);
    });
}
