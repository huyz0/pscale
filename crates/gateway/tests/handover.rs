//! What each bucket is to index follows what is committed: whoever goes away right after a commit,
//! whatever fails then, and whichever node leads.

#[path = "../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "../../store/tests/common/mod.rs"]
mod common;
#[path = "support/sessions.rs"]
mod sessions;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cell::Cell;
use cluster::World;
use pscale_blob::Faults;
use pscale_catalog::Database;
use pscale_crypto::{Key, MacKey};
use pscale_gateway::{Definitions, Gateway, Searches, Settings};
use pscale_search::service::Settings as Indexing;
use pscale_search::{IndexSet, Service, State, Tasks};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::message;
use pscale_wire::{CancelFlag, Config, Connection};
use sessions::{Client, Still, give, query, random};
use tokio::runtime::Handle;

struct Local(Handle);

impl Tasks for Local {
    fn run(&self, task: pscale_fold::BoxFuture<'static, ()>) {
        drop(self.0.spawn(task));
    }
}

/// Nodes that have search indexes and a gateway each.
struct Nodes {
    w: World,
    gateways: BTreeMap<u64, Gateway>,
}

impl Nodes {
    fn new(seed: u64, n: u64) -> Self {
        let services = Arc::<Mutex<BTreeMap<u64, Searches>>>::default();
        let mut w = World::new(seed, n, 1);
        w.settings = cell::small();
        let tasks: Arc<dyn Tasks> = Arc::new(Local(Handle::current()));
        let made = Arc::clone(&services);
        let mut cell = Cell::default();
        cell.span_bytes = 64 << 20;
        // Next to nothing of the files stays in memory.
        cell.cache_bytes = 1 << 14;
        cell.equip = Some(Arc::new(move |shared| {
            let of = &shared.storage;
            let service = Service::new(
                of.cache.clone(),
                of.keys.clone(),
                shared.mac.clone(),
                Arc::clone(&tasks),
                Arc::new(Definitions),
                Indexing {
                    pages: None,
                    ..Indexing::default()
                },
            );
            let indexes = service.clone();
            shared.indexes = Some(Arc::new(move |bucket| indexes.indexes(bucket)));
            let tasks = Arc::clone(&tasks);
            let searches = Searches::new(service, tasks, 1);
            made.lock().unwrap().insert(shared.node, searches);
        }));
        w.cell = Some(cell);
        w.start_all();
        w.elect(1);
        let services = services.lock().unwrap();
        let gateway = |id| {
            let verifier = Verifier::from_password("p", b"0123456789abcdef", 4096);
            let users = BTreeMap::from([("ann".to_string(), verifier)]);
            let store = w.store(id, 1);
            let g = Gateway::new(store, Still, users, [7; 32], random, Settings::default());
            (id, g.with_searches(services[&id].clone()))
        };
        let gateways = (1..=n).map(gateway).collect();
        drop(services);
        Nodes { w, gateways }
    }

    async fn login(&mut self, node: u64, database: &str) -> Client {
        let g = &self.gateways[&node];
        self.w
            .until(g.databases().ensure_here(database))
            .await
            .unwrap();
        let startup = Startup {
            user: "ann".into(),
            database: database.into(),
            ..Startup::default()
        };
        let config = Config {
            max_message_bytes: 1 << 20,
            pid: 1,
            key: 1,
        };
        let c = Connection::<Gateway>::new(config, CancelFlag::new());
        let mut c = Client(c.movable().authenticated(startup));
        self.w.until(c.0.begin(g, None)).await.unwrap();
        c.0.greet(&mut Vec::new()).await.unwrap();
        c
    }

    async fn run(&mut self, node: u64, c: &mut Client, sql: &str) {
        let done = query(&mut self.w, &self.gateways[&node], c, sql).await;
        done.expect(sql);
    }

    /// Asks for `sql`, and is gone after so many looks whether it is done. True if it was by then.
    async fn run_for(&mut self, node: u64, mut c: Client, sql: &str, looks: usize) -> bool {
        c.0.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
        let (mut out, mut rng) = (Vec::new(), pscale_wire::testkit::CountingRandom(0));
        let g = &self.gateways[&node];
        let mut answer = Box::pin(c.0.process(g, &mut rng, &mut out));
        for _ in 0..looks {
            tokio::select! {
                biased;
                done = &mut answer => {
                    done.unwrap();
                    return true;
                }
                () = tokio::task::yield_now() => self.w.step(),
            }
        }
        false
    }

    /// The indexes that `node` finds in its bucket's set, and whether each is as it is to be.
    async fn there(&self, node: u64) -> BTreeMap<(u64, u64), bool> {
        let files = self.w.store(node, 1).files_at(&[0; 16]).await.unwrap();
        let Some(files) = files else {
            return BTreeMap::new();
        };
        let Some(search) = &files.manifest().search else {
            return BTreeMap::new();
        };
        let mac = MacKey::new(&Key::from_bytes([3; 32]));
        let set = IndexSet::decode(71, &search.set, &mac).unwrap();
        let good = |i: &pscale_search::Index| i.state == State::Ready && !i.behind;
        let all = set.indexes().iter().map(|(k, i)| (*k, good(i)));
        all.collect()
    }

    /// The search indexes that `database` has, as `node` reads its catalog.
    async fn defined(&mut self, node: u64, database: &str) -> BTreeSet<(u64, u64)> {
        let g = &self.gateways[&node];
        let home = self.w.until(g.databases().find(database)).await.unwrap();
        let id = home.unwrap().id;
        let store = self.w.store(node, 1);
        let db = self.w.until(Database::open(store, id)).await.unwrap();
        let catalog = self.w.until(db.last_committed()).await.unwrap();
        let tables = catalog.tables();
        let ids = tables.flat_map(|t| t.searches.iter().map(|i| (id, i.id.into())));
        ids.collect()
    }

    /// Lets `node` work until its bucket has just the indexes `wanted`, all ready.
    async fn settle(&mut self, node: u64, wanted: &BTreeSet<(u64, u64)>) {
        let mut there = BTreeMap::new();
        for _ in 0..4_000 {
            let store = self.w.store(node, 1);
            // A round may fail on faults.
            let _ = self.w.until(store.maintain()).await;
            there = self.there(node).await;
            if there.keys().eq(wanted) && there.values().all(|good| *good) {
                return;
            }
            self.w.run(Duration::from_millis(20));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("{there:?}, not {wanted:?}");
    }
}

const TABLE: &str = "create table t (id int primary key, v vector(2)); \
                     insert into t select i, '[1,2]' from generate_series(1, 20) i";

/// AC-84: a client that goes away at any moment leaves the bucket with what its commit left in the
/// catalog, though nobody comes after it, and also if the catalog cannot be read at first.
#[test]
fn a_commit_is_followed_though_its_client_is_gone() {
    common::run(async {
        let mut n = Nodes::new(1, 3);
        give(&mut n.w, 1);
        let kinds = [
            "create index k on t using ivfflat (v)",
            "begin; create index j on t using hnsw (v vector_ip_ops); drop index i; commit",
            "drop table t",
        ];
        let (mut done, mut changed) = ([false; 3], [0; 3]);
        for looks in 0.. {
            for (kind, sql) in kinds.into_iter().enumerate() {
                if done[kind] {
                    continue;
                }
                let mut c = n.login(1, "a").await;
                n.run(1, &mut c, "drop table if exists t").await;
                n.run(1, &mut c, TABLE).await;
                n.run(1, &mut c, "create index i on t using ivfflat (v)")
                    .await;
                let before = n.defined(1, "a").await;
                n.settle(1, &before).await;
                done[kind] = n.run_for(1, c, sql, looks).await;
                // Nothing can be read for longer than one read is tried, if it is not in the cache.
                let broken = looks % 4 == 3;
                let objects = n.w.cell.as_ref().unwrap().objects.clone();
                objects.set_faults(Faults {
                    server_error: f64::from(broken),
                    ..Faults::NONE
                });
                n.w.run(Duration::from_millis(50));
                tokio::time::sleep(Duration::from_millis(if broken { 400 } else { 5 })).await;
                objects.set_faults(Faults::NONE);
                let now = n.defined(1, "a").await;
                changed[kind] += usize::from(now != before);
                assert!(!done[kind] || now != before, "{sql}");
                n.settle(1, &now).await;
            }
            if done == [true; 3] {
                break;
            }
        }
        // It also went away while the commit was under way, or had ended.
        assert!(changed.iter().all(|c| *c > 1), "{changed:?}");
    });
}

/// AC-84: with the lead going from node to node, no index that another dropped comes back, none that
/// it made goes, and a database that nobody uses keeps its own.
#[test]
fn each_leader_goes_on_from_what_the_last_one_committed() {
    common::run(async {
        let mut n = Nodes::new(2, 3);
        give(&mut n.w, 1);
        for database in ["quiet", "a"] {
            let mut c = n.login(1, database).await;
            n.run(1, &mut c, TABLE).await;
            n.run(1, &mut c, "create index i on t using ivfflat (v)")
                .await;
        }
        let mut c = n.login(1, "a").await;
        n.run(1, &mut c, "create index old on t using ivfflat (v)")
            .await;
        let quiet = n.defined(1, "quiet").await;
        assert_eq!(quiet.len(), 1);
        let all = |n: &BTreeSet<_>| n.union(&quiet).copied().collect::<BTreeSet<_>>();
        let of = n.defined(1, "a").await;
        assert_eq!(of.len(), 2);
        n.settle(1, &all(&of)).await;
        for (round, (leader, sql)) in [
            (
                2,
                "drop index old; create index new on t using hnsw (v vector_l2_ops)",
            ),
            (1, "create index b on t using hnsw (v vector_ip_ops)"),
            (3, "drop index b, i"),
            (1, "insert into t values (1000, '[3,4]')"),
            (2, "drop table t"),
        ]
        .into_iter()
        .enumerate()
        {
            give(&mut n.w, leader);
            // A fold may come first: it changes nothing.
            let before = n.defined(leader, "a").await;
            if round % 2 == 1 {
                n.settle(leader, &all(&before)).await;
            }
            let mut c = n.login(leader, "a").await;
            n.run(leader, &mut c, sql).await;
            let now = n.defined(leader, "a").await;
            assert_eq!(now == before, sql.starts_with("insert"), "{sql}");
            n.settle(leader, &all(&now)).await;
        }
    });
}

/// AC-84: if the leader is lost at any moment of a commit, the next one's first statement finds out what
/// came of it.
#[test]
fn a_statement_finds_what_a_lost_leader_did_not_hand_over() {
    common::run(async {
        let mut n = Nodes::new(3, 3);
        let sql = "begin; drop index i; create index j on t using ivfflat (v); commit";
        let (mut leader, mut changed) = (1, 0);
        give(&mut n.w, leader);
        for looks in 0.. {
            let mut c = n.login(leader, "a").await;
            n.run(leader, &mut c, "drop table if exists t").await;
            n.run(leader, &mut c, TABLE).await;
            n.run(leader, &mut c, "create index i on t using ivfflat (v)")
                .await;
            let before = n.defined(leader, "a").await;
            n.settle(leader, &before).await;
            let done = n.run_for(leader, c, sql, looks).await;
            leader = leader % 3 + 1;
            give(&mut n.w, leader);
            let now = n.defined(leader, "a").await;
            changed += usize::from(now != before);
            let mut c = n.login(leader, "a").await;
            n.run(leader, &mut c, "select id from t limit 1").await;
            n.settle(leader, &now).await;
            if done {
                break;
            }
        }
        assert!(changed > 1, "{changed}");
    });
}

/// Two sweeps so far apart that they close whatever is not in use: how many they did.
async fn sweep(g: &Gateway, now: &mut Duration) -> usize {
    *now += Duration::from_secs(200);
    g.close_idle(*now).await + g.close_idle(*now + Duration::from_secs(100)).await
}

/// AC-741: a commit whose client is gone keeps the database open until it is done and handed over; then
/// nothing does.
#[test]
fn a_database_stays_open_while_a_commit_goes_on_without_its_client() {
    common::run(async {
        let mut n = Nodes::new(4, 3);
        give(&mut n.w, 1);
        let (mut kept, mut now) = (0, Duration::ZERO);
        for looks in 0.. {
            let mut c = n.login(1, "a").await;
            n.run(1, &mut c, "drop table if exists t").await;
            n.run(1, &mut c, TABLE).await;
            let sql = "create index i on t using ivfflat (v)";
            let done = n.run_for(1, c, sql, looks).await;
            let mut closed = sweep(&n.gateways[&1], &mut now).await;
            kept += usize::from(closed == 0);
            for _ in 0..1_000 {
                if closed > 0 {
                    break;
                }
                n.w.until(tokio::task::yield_now()).await;
                n.w.step();
                closed = sweep(&n.gateways[&1], &mut now).await;
            }
            assert_eq!((closed, n.gateways[&1].open_databases()), (1, 0));
            // It was all handed over: each index that is defined gets built.
            let defined = n.defined(1, "a").await;
            n.settle(1, &defined).await;
            if done {
                break;
            }
        }
        assert!(kept > 1, "no commit was under way: {kept}");
    });
}
