//! Transfers between accounts in groups that three nodes lead, while nodes die, are cut off and are
//! held up: each happens whole or not at all, and is seen so. The same where each group has a copy of
//! every account, and the copies never differ (AC-105).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
#[path = "../../txn/tests/common/dsg.rs"]
#[allow(dead_code)]
mod dsg;
mod spanning;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Waker};
use std::time::Duration;

use cluster::World;
use common::run;
use dsg::{Graph, Observed};
use pscale_raft::NodeId;
use pscale_sim::Entropy;
use pscale_store::{At, Ended, Limits, Store, StoreError, Txn};
use pscale_txn::Isolation::{self, ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::{Current, LockMode, RowOp, RowOps, View};
use spanning::{DB, ERROR, key, start_with};

const GROUPS: u64 = 3;
/// Accounts, spread over the groups by their number.
const ACCOUNTS: u8 = 6;
const START: i64 = 100;
const SESSIONS: usize = 6;

/// A version of an account.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Version {
    balance: i64,
    /// Unique in the history: its transaction's number and the account's.
    id: u64,
    /// The one before, and how many there were.
    before: u64,
    depth: u64,
}

impl Version {
    fn put(&self) -> Vec<u8> {
        let all = [self.balance as u64, self.id, self.before, self.depth];
        all.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    fn get(b: Option<&[u8]>) -> Self {
        let b = b.expect("every account is there");
        let n = |i: usize| u64::from_be_bytes(b[8 * i..][..8].try_into().unwrap());
        Version {
            balance: n(0) as i64,
            id: n(1),
            before: n(2),
            depth: n(3),
        }
    }
}

#[derive(Default)]
struct History {
    /// By number: what it read and wrote, and whether it committed if that is known.
    txns: BTreeMap<u64, (Observed, Option<bool>)>,
    /// The newest version of each account that a client was told of.
    told: [u64; ACCOUNTS as usize],
    versions: BTreeMap<u64, Version>,
    commits: u64,
    /// Of those over several groups.
    spanning: u64,
    unknown: u64,
    lie: Lie,
}

/// Where an account is.
#[derive(Clone, Copy, Default, PartialEq)]
enum Lie {
    /// In the group that its number says.
    #[default]
    Apart,
    /// In all groups.
    Copied,
}

impl Lie {
    /// Where a transaction locks and writes `a`.
    async fn at(self, t: &Txn, a: u8) -> Result<At<'_>, StoreError> {
        let all = [0, 1, 2].map(|i| 1 + (u64::from(a) + i) % GROUPS);
        let groups = if self == Lie::Copied {
            &all[..]
        } else {
            &all[..1]
        };
        t.at_all(groups, || table(a)).await
    }

    /// Where the transaction `n` reads it.
    async fn near(self, t: &Txn, a: u8, n: u64) -> Result<At<'_>, StoreError> {
        match self {
            Lie::Apart => self.at(t, a).await,
            Lie::Copied => t.at(1 + n % GROUPS).await,
        }
    }
}

type Shared = Rc<RefCell<History>>;

fn account(a: u8) -> Vec<u8> {
    key(1 + u64::from(a) % GROUPS, [b'a', a])
}

/// The lock of the table that has it.
fn table(a: u8) -> Vec<u8> {
    key(1 + u64::from(a) % GROUPS, b"table")
}

/// Reads an account at `at`.
async fn read(at: &At<'_>, view: View, a: u8) -> Result<Version, StoreError> {
    at.read(view, &account(a), Version::get).await
}

/// Locks an account and answers its newest version.
async fn take(t: &Txn, at: &At<'_>, a: u8) -> Result<Version, StoreError> {
    let k = account(a);
    let view = t.view()?;
    match at.lock_current(view, &k, LockMode::NoKeyUpdate).await? {
        Current::Same => at.read(view, &k, Version::get).await,
        Current::Changed(now) => {
            assert_eq!(k, *now);
            at.read_latest(&k, Version::get).await
        }
        c => panic!("{c:?}"),
    }
}

/// Locks an account ahead of its statement if nobody has it, along with its table, and answers what
/// `view` shows of it: a write of it may then be sent without waiting for it.
async fn look(at: &At<'_>, view: View, a: u8) -> Result<Option<Version>, StoreError> {
    let k = account(a);
    let row = Some((view, &k[..], Some(LockMode::NoKeyUpdate)));
    let (_, read) = at.lock_newest((&table(a), LockMode::Share), row).await?;
    Ok(read.map(|row| Version::get(row.as_deref())))
}

/// Writes `v` in the account as `view` shows it: false if it has changed since.
async fn update(at: &At<'_>, view: View, a: u8, v: &Version) -> Result<bool, StoreError> {
    let (k, mut ops, v) = (account(a), RowOps::default(), v.put());
    ops.push(RowOp::Lock(&k, LockMode::NoKeyUpdate));
    ops.push(RowOp::Put(&k, &v));
    let (done, r) = at.run_rows(view, &ops, 0).await;
    r.map(|()| done == ops.len())
}

/// One transaction: everything read, or money moved between some accounts.
async fn session(home: Store, n: u64, iso: Isolation, mut r: Entropy, h: Shared) {
    let limits = Limits {
        deadlock: Duration::from_millis(2),
        lock: Some(Duration::from_millis(400)),
        session: None,
        prompt: false,
    };
    let (told, lie) = (h.borrow().told, h.borrow().lie);
    let t = start_with(&home, DB, iso, limits);
    let mut seen = Observed {
        own: Some(n << 8),
        ..Observed::default()
    };
    let r = async {
        if r.chance(0.3) {
            t.statement()?;
            let view = t.view()?;
            let mut sum = 0;
            for a in 0..ACCOUNTS {
                let v = read(&lie.near(&t, a, n).await?, view, a).await?;
                assert!(
                    v.depth >= told[a as usize],
                    "{n} reads the past of {a}: {v:?}"
                );
                sum += v.balance;
                seen.reads.push((a, Some(v.id)));
            }
            assert_eq!(
                sum,
                START * i64::from(ACCOUNTS),
                "{n} sees a transfer in part"
            );
            return t.commit().await;
        }
        if iso == Serializable {
            // What it only reads has a say in its commit too.
            for _ in 0..r.below(3) {
                let a = r.below(u64::from(ACCOUNTS)) as u8;
                let v = read(&lie.near(&t, a, n).await?, t.view()?, a).await?;
                seen.reads.push((a, Some(v.id)));
            }
        }
        let mut left = 0;
        let some = 2 + r.below(2) as u8;
        let first = r.below(u64::from(ACCOUNTS)) as u8;
        let step = 1 + r.below(2) as u8;
        for i in 0..some {
            let a = (first + i * step) % ACCOUNTS;
            t.statement()?;
            let ahead = iso == ReadCommitted && r.chance(0.5);
            let view = t.view()?;
            let at = lie.at(&t, a).await?;
            let mut looked = match ahead {
                true => look(&at, view, a).await?,
                false => None,
            };
            let by = if i + 1 == some {
                -left
            } else {
                r.below(20) as i64 - 10
            };
            left += by;
            let (old, new) = loop {
                let ahead = looked.take();
                let old = match ahead {
                    Some(old) => old,
                    None => take(&t, &at, a).await?,
                };
                let new = Version {
                    balance: old.balance + by,
                    id: n << 8 | u64::from(a),
                    before: old.id,
                    depth: old.depth + 1,
                };
                if ahead.is_none() || update(&at, view, a, &new).await? {
                    if ahead.is_none() {
                        at.write(&account(a), Some(&new.put())).await?;
                    }
                    break (old, new);
                }
            };
            assert!(
                old.depth >= told[a as usize],
                "{n} writes over the past of {a}: {old:?}"
            );
            seen.reads.push((a, Some(old.id)));
            seen.writes.push((a, new.id));
            h.borrow_mut().versions.insert(new.id, new);
        }
        // Its node may die before it hears.
        h.borrow_mut().txns.insert(n, (seen.clone(), None));
        t.commit().await
    };
    let r = r.await;
    let mut h = h.borrow_mut();
    let committed = match r {
        Ok(e) => {
            assert_eq!(e, Ended::Committed);
            h.commits += 1;
            let groups = seen.writes.iter().map(|(a, _)| u64::from(*a) % GROUPS);
            let groups: std::collections::BTreeSet<_> = groups.collect();
            h.spanning += u64::from(groups.len() > 1);
            for (a, id) in &seen.writes {
                let depth = h.versions[id].depth;
                let told = &mut h.told[*a as usize];
                *told = depth.max(*told);
            }
            Some(true)
        }
        Err(StoreError::Unknown) => {
            h.unknown += 1;
            None
        }
        Err(_) => Some(false),
    };
    h.txns.insert(n, (seen, committed));
}

type Running = Pin<Box<dyn Future<Output = ()>>>;

/// What the accounts hold in the end is what the sessions were told.
async fn check(home: &Store, iso: Isolation, h: &History) {
    let t = start_with(home, DB, RepeatableRead, Limits::default());
    let view = t.view().unwrap();
    let (mut sum, mut order) = (0, BTreeMap::new());
    for a in 0..ACCOUNTS {
        let mut copies = Vec::new();
        for n in 0..GROUPS {
            let at = h.lie.near(&t, a, n).await.unwrap();
            copies.push(read(&at, view, a).await.unwrap());
        }
        let last = copies[0];
        assert_eq!(copies, [last; GROUPS as usize], "{a}");
        sum += last.balance;
        let mut all = vec![last.id];
        while let Some(v) = h.versions.get(all.last().unwrap()) {
            all.push(v.before);
        }
        assert_eq!(all.len() as u64, last.depth + 1);
        all.reverse();
        order.insert(a, all);
    }
    assert_eq!(sum, START * i64::from(ACCOUNTS));
    let mut done = vec![Observed {
        writes: (0..ACCOUNTS).map(|a| (a, u64::from(a))).collect(),
        ..Observed::default()
    }];
    for (n, (seen, committed)) in &h.txns {
        let there = |(a, id): &(u8, u64)| order[a].contains(id);
        let whole = seen.writes.iter().all(there);
        assert!(
            whole || !seen.writes.iter().any(there),
            "{n} is there in part"
        );
        match committed {
            Some(c) if !seen.writes.is_empty() => assert_eq!(whole, *c, "{n}"),
            _ => {}
        }
        if whole && *committed != Some(false) {
            done.push(seen.clone());
        }
    }
    let g = Graph::build(&done, &order);
    assert_eq!(g.g1(), None);
    match iso {
        RepeatableRead => assert_eq!(g.g_single(), None),
        Serializable => assert_eq!(g.any_cycle(), None),
        ReadCommitted => {}
    }
}

/// How the accounts begin.
async fn fill(home: &Store, lie: Lie) {
    let t = start_with(home, DB, ReadCommitted, Limits::default());
    t.view().unwrap();
    for a in 0..ACCOUNTS {
        let v = Version {
            balance: START,
            id: u64::from(a),
            before: 0,
            depth: 0,
        };
        let at = lie.at(&t, a).await.unwrap();
        at.write(&account(a), Some(&v.put())).await.unwrap();
    }
    assert_eq!(t.commit().await, Ok(Ended::Committed));
}

/// Who serves the accounts' home, of those that a client could reach.
fn home(w: &World) -> Option<NodeId> {
    w.serving(1).first().copied()
}

async fn bank(seed: u64, for_ms: u64, lie: Lie) -> (u64, u64, u64) {
    let mut r = Entropy::new(seed);
    let iso = [ReadCommitted, RepeatableRead, Serializable][(seed % 3) as usize];
    let mut w = World::new(seed, 3, GROUPS);
    w.settings.clock_error = Some(ERROR);
    w.settings.txn.snapshot_keep = Duration::from_secs(60);
    w.settings.txn.participant_timeout = Duration::from_secs(1);
    for m in w.nodes.values_mut() {
        m.ahead = r.below(ERROR.as_nanos() as u64);
    }
    w.start_all();
    for g in 1..=GROUPS {
        w.elect(g);
    }
    let first = w.store(home(&w).unwrap(), 1);
    w.until(fill(&first, lie)).await;
    drop(first);
    w.net.lock().unwrap().loss = [0.0, 0.02, 0.1][r.below(3) as usize];
    let h = Shared::default();
    h.borrow_mut().lie = lie;
    let mut sessions: Vec<(NodeId, Running)> = Vec::new();
    let mut n = 0;
    let end = w.time.ms() + for_ms;
    // The node something is wrong with, and until when.
    let mut ill: Option<(NodeId, u64)> = None;
    while w.time.ms() < end || !sessions.is_empty() || ill.is_some() {
        let now = w.time.ms();
        assert!(now < end + 60_000, "it does not end");
        if now < end
            && sessions.len() < SESSIONS
            && r.chance(0.2)
            && let Some(at) = home(&w)
        {
            n += 1;
            let s = session(w.store(at, 1), n, iso, r.fork(), h.clone());
            sessions.push((at, Box::pin(s)));
        }
        let mut cx = Context::from_waker(Waker::noop());
        sessions.retain_mut(|(at, s)| !w.is_up(*at) || s.as_mut().poll(&mut cx).is_pending());
        match ill {
            None if now < end && r.chance(0.004) => {
                let id = 1 + r.below(3);
                ill = Some((id, now + 50 + r.below(1_500)));
                match r.below(3) {
                    0 => {
                        let lost = sessions.extract_if(.., |(at, _)| *at == id).count();
                        h.borrow_mut().unknown += lost as u64;
                        w.crash(id);
                    }
                    1 => drop(w.net.lock().unwrap().alone.insert(id)),
                    _ => w.nodes.get_mut(&id).unwrap().held_until = now + 50 + r.below(600),
                }
            }
            Some((id, until)) if now >= until => {
                if w.nodes[&id].store.is_none() {
                    w.start(id);
                }
                w.net.lock().unwrap().alone.clear();
                ill = None;
            }
            _ => {}
        }
        w.step();
        tokio::task::yield_now().await;
    }
    w.net.lock().unwrap().loss = 0.0;
    // What was on its way ends.
    w.run(Duration::from_secs(3));
    for g in 1..=GROUPS {
        w.elect(g);
    }
    let last = w.store(home(&w).unwrap(), 1);
    let h = h.take();
    w.until(check(&last, iso, &h)).await;
    (h.commits, h.spanning, h.unknown)
}

fn sweep(seeds: std::ops::Range<u64>, lie: Lie) {
    let (mut commits, mut spanning, mut unknown) = (0, 0, 0);
    let n = seeds.end - seeds.start;
    for seed in seeds {
        let _ = writeln!(std::io::stderr(), "seed {seed}");
        let (c, s, u) = run(bank(seed, 3_000, lie));
        commits += c;
        spanning += s;
        unknown += u;
    }
    let _ = writeln!(
        std::io::stderr(),
        "{commits} commits, {spanning} over groups, {unknown} unknown"
    );
    assert!(commits > 20 * n && spanning > 5 * n, "{commits} {spanning}");
}

#[test]
fn transfers_are_whole_whatever_happens_to_the_nodes() {
    sweep(0..30, Lie::Apart);
}

#[test]
fn copies_never_differ_whatever_happens_to_the_nodes() {
    sweep(0..30, Lie::Copied);
}

/// `SEEDS=a..b`, and `COPIED=1`.
#[test]
#[ignore = "long"]
fn transfers_long() {
    let seeds = std::env::var("SEEDS").unwrap_or("0..500".into());
    let (a, b) = seeds.split_once("..").unwrap();
    let lie = std::env::var("COPIED").map_or(Lie::Apart, |_| Lie::Copied);
    sweep(a.parse().unwrap()..b.parse().unwrap(), lie);
}
