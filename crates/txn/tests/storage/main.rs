//! AC-136: the whole storage path in the simulator. Three nodes run one group of two buckets over
//! one object store, folding and compacting all the time, while processes die, stop and lose touch, and
//! requests fail, take long, or are done without an answer. No acknowledged commit may be lost, every read
//! gives what its snapshot saw, from memory or files, and the history is one the isolation level allows.

#[path = "../common/dsg.rs"]
#[allow(dead_code)]
mod dsg;
macro_rules! sweeps {
    ($sweep:expr; $($name:ident $part:literal)*) => {
        $(#[test]
        fn $name() {
            ($sweep)(20 * $part..20 * ($part + 1));
        })*
    };
}

mod anew;
mod node;
mod prepared;
mod scripted;
mod session;
mod spanning;
mod testkit {
    use pscale_sst as sst;
    include!("../../../sst/src/testkit.rs");
}
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsg::{Graph, Observed};
use pscale_blob::{
    Blob, BlobSettings, BudgetSettings, ClassLimits, Faults, MemStore, Priority, Timer, VirtualTime,
};
use pscale_bucket::store::{ObjectManifests, sst_key};
use pscale_bucket::{Fold, View};
use pscale_cache::{Cache, CacheSettings, PageLock, PageSettings};
use pscale_clock::Timestamp;
use pscale_crypto::{Key, MacKey, SeededAead, SeededRandom};
use pscale_fold::compact::{Options, Policy};
use pscale_fold::{Files, FoldError, Logged, Record, Shared, Storage, Tenure, Work};
use pscale_raft::{Config, Index, Membership, NodeId, ProposeError, Term};
use pscale_sim::{Entropy, SimDisk, SimTime};
use pscale_sst::WriterOptions;
use pscale_sst::zone::NoZones;
use pscale_txlog::{
    self as txlog, Applied, Batch, Ciphers, ConfigRequest, Dropped, GroupId, Host, Node, SealError,
};
use pscale_txn::{
    Base, BeginOptions, Commit, Current, Engine, Insert, Isolation, Known, Layout, LockMode,
    Memory, Replica, Settings, Step, TxnError, TxnId,
};
use session::{Client, db_of, layout, tag};
use testkit::TestKeys;
use world::{Counts, World};

const G: GroupId = 7;
const KEYS: u8 = 8;
/// Transactions open at once on a leader.
const CLIENTS: usize = 6;
/// Milliseconds a transaction waits for another before it gives up.
const PATIENCE: u32 = 40;
/// Steps of a run with faults, and of quiet after them: longer than anything is kept.
const NOISE: u64 = 6_000;
const QUIET: u64 = 6_000;
const RETIRE_AFTER: Duration = Duration::from_millis(1_500);

/// Elections within half a second.
fn raft_config(id: NodeId, group: GroupId) -> Config {
    Config {
        election_ticks: 20,
        heartbeat_ticks: 3,
        lease_ticks: 15,
        ..Config::new(id, group)
    }
}

/// What the processes share: the object store, its clock and the settings.
struct Cell {
    group: GroupId,
    time: Arc<VirtualTime>,
    objects: MemStore,
    keys: Arc<TestKeys>,
    fold: pscale_fold::Settings,
    txn: Settings,
    /// Bytes of the log kept for a node that lacks them, and how often one began anew.
    retained: usize,
    resets: Arc<AtomicU64>,
}

impl Cell {
    fn new(seed: u64) -> Self {
        let time = Arc::new(VirtualTime::new());
        let objects = MemStore::new(time.clone(), seed);
        objects.set_faults(Faults {
            slowdown: 0.08,
            server_error: 0.1,
            lost_response: 0.1,
            conflict: 0.05,
            latency: Duration::from_millis(3),
            slow: 0.05,
            slow_factor: 20,
            ..Faults::NONE
        });
        let small = WriterOptions {
            block_size: 256,
            index_partition: 256,
            filter_keys: 16,
            ..WriterOptions::default()
        };
        Self {
            group: G,
            objects,
            time,
            keys: Arc::new(TestKeys::new()),
            fold: pscale_fold::Settings {
                dead: pscale_fold::compact::DeadRows::default(),
                compact: Options {
                    writer: small.clone(),
                    target_bytes: 512,
                    max_bytes: 1 << 10,
                    ..Options::default()
                },
                flush: small,
                policy: Policy {
                    l0_ratio_pct: 0,
                    l0_files_max: 20,
                    l0_merge_files: 3,
                    l0_alike_pct: 300,
                },
                retire_after: RETIRE_AFTER,
            },
            txn: Settings {
                fold_bytes: 700,
                fold_age: Duration::from_secs(2),
                dead_rows_noted: 1,
                ..Settings::default()
            },
            retained: 1 << 30,
            resets: Arc::default(),
        }
    }

    fn calm(&self) {
        self.objects.set_faults(Faults {
            latency: Duration::from_millis(1),
            ..Faults::NONE
        });
    }

    /// The client of a new process of `node`, and its cache, cold.
    fn blob(&self, node: u64) -> Blob {
        let c = ClassLimits {
            peak_per_s: 1e9,
            sustained_per_s: 1e9,
        };
        let unlimited = BlobSettings {
            budget: BudgetSettings {
                put: c,
                get: c,
                ..BudgetSettings::default()
            },
            ..BlobSettings::default()
        };
        Blob::new(
            Arc::new(self.objects.clone()),
            self.time.clone(),
            unlimited,
            node,
        )
    }

    fn shared(&self, node: u64, rng: Entropy) -> Shared<NoZones> {
        let blob = self.blob(node);
        let cache = CacheSettings {
            ram_data_bytes: 64 << 10,
            ram_meta_bytes: 64 << 10,
            ram_shards: 1,
            pages: PageSettings {
                arena_bytes: 1 << 20,
                overflow_bytes: 16 << 20,
                span_bytes: 0,
                lock: PageLock::AllowUnlocked,
            },
            ..CacheSettings::default()
        };
        let cache = Cache::new(blob.clone(), None, &cache).unwrap();
        let rng = Mutex::new(rng);
        Shared {
            manifests: Arc::new(ObjectManifests::new(blob.clone())),
            storage: Storage {
                blob,
                cache,
                keys: self.keys.clone(),
            },
            mac: MacKey::new(&Key::from_bytes([3; 32])).into(),
            node,
            settings: self.fold.clone(),
            zones: NoZones,
            random: Arc::new(move || u128::from(rng.lock().unwrap().next_u64())),
            indexes: None,
        }
    }
}

/// A key's versions, oldest first, each with a number of its own; no tag is a delete.
type Chain = Vec<(Timestamp, Option<u64>, u64)>;

/// Every version the log's commits made.
fn versions(w: &World) -> BTreeMap<u8, Chain> {
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    let truth = w.truth.lock().unwrap();
    prepared::commits(truth.values(), &mut |c| e.replay(c).unwrap());
    let chain = |k: u8| {
        let key = session::key(k);
        let (mut ts, mut out) = (Timestamp::ZERO, Chain::new());
        while let Some(next) = e.memory().first_after(&key, ts) {
            let v = e.memory().get(&key, next).unwrap().value.map(tag);
            out.push((next, v, v.unwrap_or(1 << 63 | next.as_u64())));
            ts = next;
        }
        out
    };
    (0..KEYS).map(|k| (k, chain(k))).collect()
}

/// The version of a key at `ts`.
fn at(chain: &Chain, ts: Timestamp) -> Option<&(Timestamp, Option<u64>, u64)> {
    chain.iter().rev().find(|v| v.0 <= ts)
}

/// Checks what the clients saw against what the log holds; how many commits were acknowledged.
fn check_history(w: &World, seed: u64, truth: &BTreeMap<u8, Chain>) -> usize {
    let mut history = w.history.lock().unwrap();
    if let Some(rest) = &w.rest {
        let rest = rest.lock().unwrap();
        for t in history.iter_mut() {
            t.at = t.branch.map_or(t.at, |b| *rest.decided.get(&b)?);
        }
    }
    check(&history, w.serializable, seed, truth)
}

/// Whether `history` is one its isolation levels allow over the versions in `truth`.
fn check(
    history: &[session::Txn],
    serializable: bool,
    seed: u64,
    truth: &BTreeMap<u8, Chain>,
) -> usize {
    let mut committed = Vec::new();
    let mut acked = 0;
    for t in history.iter() {
        let mut seen = Observed::default();
        for &(ts, k, got) in &t.reads {
            let v = at(&truth[&k], ts);
            let want = v.and_then(|v| v.1);
            assert_eq!(
                got, want,
                "seed {seed}: key {k} read by {t:?}\n{:?}",
                truth[&k]
            );
            if !t.read_committed {
                seen.reads.push((k, v.map(|v| v.2)));
            }
        }
        let mut there = 0;
        for (k, v) in &t.writes {
            let found = truth[k].iter().find(|c| Some(c.0) == t.at && c.1 == *v);
            seen.writes.extend(found.map(|c| (*k, c.2)));
            there += usize::from(found.is_some());
            if let Some(found) = found
                && t.inserts.contains(k)
            {
                let before = truth[k].iter().rev().find(|c| c.0 < found.0);
                let live = before.is_some_and(|c| c.1.is_some());
                assert!(!live, "seed {seed}: {k} was not free for {t:?}");
                if before.is_some_and(|c| c.0 > t.snapshot) {
                    seen.born.push(*k);
                }
            }
        }
        let done = match t.end {
            Some(node::Outcome::Committed) => {
                assert_eq!(
                    there,
                    t.writes.len(),
                    "seed {seed}: lost, though acknowledged: {t:?}"
                );
                acked += 1;
                true
            }
            Some(node::Outcome::Unknown) => {
                assert!(
                    there == 0 || there == t.writes.len(),
                    "seed {seed}: torn: {t:?}"
                );
                there > 0
            }
            Some(node::Outcome::Failed) | None => {
                assert_eq!(there, 0, "seed {seed}: committed after it failed: {t:?}");
                false
            }
        };
        if done {
            committed.push(seen);
        }
    }
    let order = truth.iter();
    let order = order.map(|(k, c)| (*k, c.iter().map(|v| v.2).collect()));
    let g = Graph::build(&committed, &order.collect());
    assert_eq!(g.g1(), None, "seed {seed}: G1");
    assert_eq!(g.g_single(), None, "seed {seed}: G-single");
    if serializable {
        assert_eq!(g.any_cycle(), None, "seed {seed}: a SERIALIZABLE cycle");
    }
    acked
}

/// The newest row of every key, read on the leader, must be the log's newest.
fn check_leader(w: &mut World, seed: u64) -> usize {
    let l = w.leader();
    let p = w.process(l);
    let rows = w.block_on(Client::new(p, Entropy::new(seed), 0).everything());
    let truth = versions(w);
    let want = truth.iter().filter_map(|(k, c)| Some((*k, c.last()?.1?)));
    let rows = rows.expect("a quiet leader answers");
    assert_eq!(
        rows,
        want.collect(),
        "seed {seed}: node {} reads other rows",
        l + 1
    );
    l
}

/// Every file a manifest names is there, and every other file there is on its list to delete.
fn check_objects(w: &mut World, seed: u64) {
    let shared = w.cell.shared(9, Entropy::new(seed));
    // Those of one of several groups may see too little.
    let shared_machines = w.shared;
    let l = w.leader();
    let tenure = w.process(l).state().rep.tenure().cloned().unwrap();
    let (there, named, listed) = w.block_on(async move {
        let list = shared.storage.blob.list("", None, Priority::Background);
        let there: BTreeSet<_> = (list.await.unwrap().keys.iter())
            .map(ToString::to_string)
            .filter(|k| !k.contains("manifest"))
            .collect();
        let (mut named, mut listed) = (BTreeSet::new(), BTreeSet::new());
        for bucket in layout().buckets() {
            let files = Files::new(bucket, shared.clone());
            // Read by no node of the group: there is no log to hold it against.
            let v = files.load(&tenure, &Logged::unheard()).await.unwrap();
            assert!(shared_machines || v.is_some(), "every bucket was folded");
            let Some(v) = v else { continue };
            let m = v.manifest();
            let key = |id| sst_key(bucket, id).to_string();
            named.extend(m.set.ssts.iter().map(|e| key(e.id)));
            listed.extend(m.retired.iter().map(|r| key(r.id)));
        }
        (there, named, listed)
    });
    let missing: Vec<_> = named.difference(&there).collect();
    assert!(
        missing.is_empty(),
        "seed {seed}: deleted, though named: {missing:?}"
    );
    let lost: Vec<_> = there
        .iter()
        .filter(|k| !named.contains(*k) && !listed.contains(*k))
        .collect();
    assert!(
        lost.is_empty(),
        "seed {seed}: no manifest knows of {lost:?}"
    );
}

/// Runs `seed` and checks it; how many commits were acknowledged, and what the run went through.
fn run(mut w: World, seed: u64) -> (usize, Counts) {
    for _ in 0..NOISE {
        w.step();
    }
    w.calm();
    let truth = versions(&w);
    let acked = check_history(&w, seed, &truth);
    // Whoever leads dies, three times over: its memory is gone and another reads the files.
    for _ in 0..3 {
        let l = check_leader(&mut w, seed);
        w.crash(l, 1_000);
        for _ in 0..200 {
            w.step();
        }
    }
    check_leader(&mut w, seed);
    check_objects(&mut w, seed);
    if w.rest.is_some() {
        scripted::the_log_goes_past_every_outcome(&mut w, seed);
    }
    (acked, w.counts())
}

/// Runs the seeds and checks that together they went through what they are for.
fn sweep(seeds: std::ops::Range<u64>, world: fn(u64) -> World) -> Counts {
    let n = seeds.end - seeds.start;
    let (mut acked, mut all) = (0, Counts::default());
    for seed in seeds {
        let (a, c) = run(world(seed), seed);
        acked += a;
        all += c;
    }
    assert!(acked as u64 > 100 * n, "too few commits: {acked}");
    let least = [
        all.crashes,
        all.pauses,
        all.cuts,
        all.rounds_failed,
        all.leaders,
        all.folds,
        all.compactions,
        all.purges,
    ];
    assert!(
        least.iter().all(|&c| c >= n / 2),
        "a run too quiet: {all:?}"
    );
    all
}

/// AC-5: the same with transactions that prepare and wait for other groups.
fn sweep_spread(seeds: std::ops::Range<u64>) {
    let n = seeds.end - seeds.start;
    let all = sweep(seeds.clone(), World::spread);
    assert!(all.outcomes > 20 * n, "few prepared: {all:?}");
    assert!(all.locks_only > n, "all wrote: {all:?}");
    assert!(all.needed > n, "no fold met a prepare: {all:?}");
    assert!(all.taken > 5 * n && all.too_old > n, "{all:?}");
}

sweeps! {
    |seeds| _ = sweep(seeds, World::new);
    storage_path_seeds_0_to_19 0
    storage_path_seeds_20_to_39 1
    storage_path_seeds_40_to_59 2
    storage_path_seeds_60_to_79 3
    storage_path_seeds_80_to_99 4
    storage_path_seeds_100_to_119 5
    storage_path_seeds_120_to_139 6
    storage_path_seeds_140_to_159 7
    storage_path_seeds_160_to_179 8
    storage_path_seeds_180_to_199 9
}

sweeps! {
    sweep_spread;
    prepared_seeds_0_to_19 0
    prepared_seeds_20_to_39 1
    prepared_seeds_40_to_59 2
    prepared_seeds_60_to_79 3
    prepared_seeds_80_to_99 4
    prepared_seeds_100_to_119 5
    prepared_seeds_120_to_139 6
    prepared_seeds_140_to_159 7
    prepared_seeds_160_to_179 8
    prepared_seeds_180_to_199 9
}

/// `SEEDS=200..1200 cargo test --release -p pscale-txn --test storage -- --ignored`
#[test]
#[ignore = "a long sweep, run by hand"]
fn long_sweep() {
    let seeds = seeds();
    sweep(seeds.clone(), World::new);
    sweep_spread(seeds.clone());
    anew::sweep_anew(seeds);
}

#[test]
fn one_seed_reproduces_exactly() {
    let digest = |seed| {
        let mut w = World::new(seed);
        for _ in 0..2_000 {
            w.step();
        }
        let (h, t) = (w.history.lock().unwrap(), w.truth.lock().unwrap());
        format!("{h:?} {t:?}")
    };
    assert!(digest(3) == digest(3));
}

/// The seeds asked for by hand.
fn seeds() -> std::ops::Range<u64> {
    let range = std::env::var("SEEDS").unwrap_or("200..1200".into());
    let (from, to) = range.split_once("..").expect("from..to");
    from.parse().unwrap()..to.parse().unwrap()
}
