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
use pscale_wire::{
    Block, CancelFlag, Config, Connection, Flow, Out, Portable, Resume, Service, Severity,
    Transport, TxStatus,
};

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
    let flow = w
        .until(Box::pin(c.0.process(g, &mut rng, &mut out)))
        .await
        .unwrap();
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

/// What `g` sends for `sql`, and what it notes of what goes along.
async fn said(w: &mut World, g: &Gateway, c: &mut Client, sql: &str) -> (Vec<u8>, Vec<u8>) {
    struct Both(Vec<u8>, Vec<u8>);
    impl Transport for Both {
        async fn send(&mut self, out: &mut Out) -> std::io::Result<()> {
            self.0.extend_from_slice(out.bytes());
            self.1.extend_from_slice(out.state());
            Ok(())
        }
    }
    let mut to = Both(Vec::new(), Vec::new());
    c.0.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
    let mut rng = CountingRandom(0);
    w.until(Box::pin(c.0.process(g, &mut rng, &mut to)))
        .await
        .unwrap();
    (to.0, to.1)
}

/// `g` hands the session over with the next message; how long what it has not handled is.
async fn moves(g: &Gateway, c: &mut Client) -> usize {
    c.0.feed(&message(b'Q', b"select 1\0"));
    let mut out = Vec::new();
    let mut rng = CountingRandom(0);
    let flow = Box::pin(c.0.process(g, &mut rng, &mut out)).await;
    assert_eq!((flow.unwrap(), out.len()), (Flow::Moved, 0));
    c.0.input().len()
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
            w.until(g.databases().ensure_here("postgres"))
                .await
                .unwrap();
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
            ids.insert(directory.find(name).await.unwrap().expect(name).id);
        }
        assert_eq!(ids.len(), 4, "a database id was given twice");
    });
}

/// A session that may go on elsewhere ends no more than its transaction, with the one error that
/// says that nothing of it was done.
#[test]
fn a_movable_session_loses_its_transaction_and_hands_over_the_rest() {
    common::run(async {
        let mut w = World::new(5, 3, 1);
        w.start_all();
        give(&mut w, 1);
        let verifier = Verifier::from_password("p", b"0123456789abcdef", 4096);
        let gateway = |w: &World, n| {
            let users = BTreeMap::from([("ann".to_string(), verifier.clone())]);
            Gateway::new(
                w.store(n, 1),
                Still,
                users,
                [7; 32],
                random,
                Settings::default(),
            )
        };
        let (g, next) = (gateway(&w, 1), gateway(&w, 2));
        w.until(g.databases().ensure_here("postgres"))
            .await
            .unwrap();
        let startup = Startup {
            user: "ann".into(),
            database: "postgres".into(),
            ..Startup::default()
        };
        let config = Config {
            max_message_bytes: 1 << 20,
            pid: 1,
            key: 1,
        };
        let new = || {
            let c = Connection::<Gateway>::new(config, CancelFlag::new());
            Client(c.movable().authenticated(startup.clone()))
        };
        let begun = async |w: &mut World, g: &Gateway, resume| {
            let mut c = new();
            w.until(c.0.begin(g, resume)).await.unwrap();
            c.0.greet(&mut Vec::new()).await.unwrap();
            c
        };
        let mut idle = begun(&mut w, &g, None).await;
        query(&mut w, &g, &mut idle, "create table t (a int primary key)")
            .await
            .unwrap();
        // Read, written, or no more than set; seen by a statement or by the commit.
        let mut open = Vec::new();
        for (first, then) in [
            ("select 1", "select a from t"),
            ("select a from t", "select a from t"),
            ("insert into t values (1)", "insert into t values (2)"),
            ("insert into t values (3)", "commit"),
            ("select a from t", "savepoint s"),
            ("set local my.own = 1", "select 1"),
            ("set my.own = 1", "select 1"),
            ("savepoint s", "select a from t"),
        ] {
            let mut c = begun(&mut w, &g, None).await;
            query(&mut w, &g, &mut c, &format!("begin; {first}"))
                .await
                .unwrap();
            open.push((c, then));
        }
        let mut only = begun(&mut w, &g, None).await;
        let told = said(
            &mut w,
            &g,
            &mut only,
            "begin isolation level serializable read only",
        )
        .await;
        let mut kept = begun(&mut w, &g, None).await;
        let (mut kept_along, sets) = (Portable::default(), "begin; set my.own = 1");
        for sql in [sets, "commit and chain", "set my.own = 2"] {
            let noted = said(&mut w, &g, &mut kept, sql).await.1;
            kept_along.apply(&noted).unwrap();
        }
        let mut chained = begun(&mut w, &g, None).await;
        let begin = "begin isolation level repeatable read read only; select a from t";
        query(&mut w, &g, &mut chained, begin).await.unwrap();
        give(&mut w, 2);
        // A block that has only begun goes along, also one chained to a block that failed here:
        // another failure would follow each `ROLLBACK AND CHAIN`.
        assert_eq!(moves(&g, &mut only).await, 14);
        let e = query(&mut w, &g, &mut chained, "select a from t").await;
        assert!(e.unwrap_err().contains("40001"));
        let r = query(&mut w, &g, &mut chained, "rollback and chain").await;
        r.unwrap();
        assert_eq!(chained.0.tx_status(), TxStatus::InBlock);
        assert_eq!(moves(&g, &mut chained).await, 14);
        let mut portable = Portable::default();
        portable.apply(&told.1).unwrap();
        for (block, first) in [
            (Block::Begun, "select 1"),
            (Block::Lost, "rollback and chain"),
        ] {
            let resume = Resume {
                portable: portable.clone(),
                block,
                skip: false,
            };
            let mut c = begun(&mut w, &next, Some(resume)).await;
            query(&mut w, &next, &mut c, first).await.expect(first);
            for (name, value) in [("isolation", "serializable"), ("read_only", "on")] {
                let show = format!("show transaction_{name}");
                let r = query(&mut w, &next, &mut c, &show).await;
                assert_eq!(r.unwrap(), [value], "{block:?}");
            }
        }
        // What was committed goes along though the session was never idle since; no more does.
        for (block, first) in [(Block::Begun, "select 1"), (Block::Lost, "rollback")] {
            let resume = Resume {
                portable: kept_along.clone(),
                block,
                skip: false,
            };
            let mut c = begun(&mut w, &next, Some(resume)).await;
            query(&mut w, &next, &mut c, first).await.expect(first);
            let r = query(&mut w, &next, &mut c, "show my.own").await;
            assert_eq!(r.unwrap(), ["1"], "{block:?}");
        }
        for (mut c, then) in open {
            let e = query(&mut w, &g, &mut c, then).await;
            let e = e.expect_err(then);
            assert!(
                e.starts_with("Continue") && e.contains("40001"),
                "{then}: {e}"
            );
            if then != "commit" {
                let e = query(&mut w, &g, &mut c, "select 1").await.unwrap_err();
                assert!(e.contains("25P02"), "{e}");
                query(&mut w, &g, &mut c, "rollback").await.unwrap();
            }
            assert_eq!(moves(&g, &mut c).await, 14);
        }
        for (block, then, error) in [
            (Block::None, "select a from t", None),
            (Block::Lost, "rollback", None),
            (Block::Lost, "select 1", Some("40001")),
            (Block::Lost, "commit", Some("40001")),
            (Block::Lost, "rollback to s", Some("40001")),
            (Block::Failed, "select 1", Some("25P02")),
            (Block::Failed, "rollback to s", Some("40001")),
            (Block::Failed, "commit", None),
        ] {
            let resume = Resume {
                portable: Portable::default(),
                block,
                skip: false,
            };
            let mut c = begun(&mut w, &next, Some(resume)).await;
            let r = query(&mut w, &next, &mut c, then).await;
            assert_eq!(
                c.0.tx_status() == TxStatus::Idle,
                then != "select 1" && then != "rollback to s" && then != "savepoint s"
            );
            let told = r.as_ref().err().map(|e| e.contains(error.unwrap_or("?")));
            assert_eq!(told, error.map(|_| true), "{block:?} {then}: {r:?}");
            // A commit ends it, whatever it says.
            if error.is_some() && then != "commit" {
                let e = query(&mut w, &next, &mut c, "select 1").await.unwrap_err();
                assert!(e.contains("25P02"), "{e}");
                query(&mut w, &next, &mut c, "rollback").await.unwrap();
            }
            assert!(
                query(&mut w, &next, &mut c, "select a from t")
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        // A client that is connected already is not one too many.
        let settings = Settings {
            max_connections: 1,
            ..Settings::default()
        };
        let small = Gateway::new(
            w.store(2, 1),
            Still,
            BTreeMap::new(),
            [7; 32],
            random,
            settings,
        );
        let again = || Resume {
            portable: Portable::default(),
            block: Block::None,
            skip: false,
        };
        let _first = begun(&mut w, &small, Some(again())).await;
        let _second = begun(&mut w, &small, Some(again())).await;
        let e = w.until(new().0.begin(&small, None)).await.unwrap_err();
        assert_eq!((e.severity, &e.code), (Severity::Fatal, b"53300"));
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
