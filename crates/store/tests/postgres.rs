//! AC-137: what interleaved transactions did on Postgres 17 (`oracle/*.txt`, recorded by
//! `scripts/txn-oracle.sh`), replayed statement by statement: every row read, every count, every
//! SQLSTATE and every wait must be the same, with the rows in memory and with folds and
//! compactions between any two statements.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::future::poll_fn;
use std::mem::take;
use std::ops::Bound::{Excluded, Included};
use std::task::Poll;
use std::time::Duration;

use cell::{Cell, small};
use common::{DB, Pinned, begin_with, run};
use pscale_sim::Entropy;
use pscale_store::{Chunk, Limits, Store, StoreError, Txn};
use pscale_txn::{BeginOptions, Current, Insert, Isolation, LockMode, TxnError, View};

const HERMITAGE: (&str, usize) = (include_str!("oracle/hermitage.txt"), 36);
const RANDOM: (&str, usize) = (include_str!("oracle/random.txt"), 518);

fn key(k: u32) -> Vec<u8> {
    [&DB.to_be_bytes()[..], &k.to_be_bytes()].concat()
}

/// A row as the transcripts show it.
fn shown(key: &[u8], v: &[u8]) -> String {
    let k = u32::from_be_bytes(key[8..].try_into().unwrap());
    format!("{k}={}", str::from_utf8(v).unwrap())
}

/// One session: what the executor does for the statements of the transcripts.
struct Session {
    t: Txn,
    read_only: bool,
    saved: Option<u32>,
}

impl Session {
    async fn row(&self, view: View, k: u32) -> Result<Option<String>, StoreError> {
        let key = key(k);
        self.t.read(view, &key, |v| v.map(|v| shown(&key, v))).await
    }

    async fn rows(&self, view: View, from: u32, to: u32) -> Result<Vec<String>, StoreError> {
        let (mut rows, mut chunk) = (Vec::new(), Chunk::new());
        loop {
            let (from, to) = (key(from), key(to));
            self.t
                .scan(view, Included(&from), Excluded(&to), &mut chunk)
                .await?;
            rows.extend((0..chunk.len()).map(|i| shown(chunk.row(i).0, chunk.row(i).1)));
            if !chunk.more() {
                return Ok(rows);
            }
        }
    }

    /// Locks the row the statement sees; as it is now, if it is still there under its key.
    async fn lock(&self, view: View, k: u32, mode: LockMode) -> Result<Option<String>, StoreError> {
        if self.read_only {
            return Err(StoreError::Txn(TxnError::ReadOnlyTransaction));
        }
        let Some(seen) = self.row(view, k).await? else {
            return Ok(None);
        };
        let key = key(k);
        match self.t.lock_current(view, &key, mode).await? {
            Current::Same => Ok(Some(seen)),
            Current::Changed(at) => {
                // The condition is on the key: a row that has another is locked and passed over.
                if *at != *key {
                    return Ok(None);
                }
                self.t
                    .read_latest(&key, |v| v.map(|v| shown(&key, v)))
                    .await
            }
            Current::Deleted | Current::SelfModified | Current::Held => Ok(None),
        }
    }

    async fn statement(&self, op: &str) -> Result<String, StoreError> {
        let none = |rows: Vec<String>| match rows.is_empty() {
            true => "none".to_owned(),
            false => rows.join(" "),
        };
        let num = |s: &str| s.parse::<u32>().unwrap();
        self.t.statement()?;
        let view = self.t.view()?;
        let words: Vec<&str> = op.split(' ').collect();
        Ok(match words[..] {
            ["read", k] => none(self.row(view, num(k)).await?.into_iter().collect()),
            ["scan", from, to] => none(self.rows(view, num(from), num(to)).await?),
            ["lock", k, mode] => {
                let mode = match mode {
                    "update" => LockMode::Update,
                    "nokey" => LockMode::NoKeyUpdate,
                    "share" => LockMode::Share,
                    "keyshare" => LockMode::KeyShare,
                    m => panic!("{m}"),
                };
                none(self.lock(view, num(k), mode).await?.into_iter().collect())
            }
            ["update", k, v] => match self.lock(view, num(k), LockMode::NoKeyUpdate).await? {
                Some(_) => {
                    self.t.write(&key(num(k)), Some(v.as_bytes()))?;
                    "1".into()
                }
                None => "0".into(),
            },
            ["delete", k] => match self.lock(view, num(k), LockMode::Update).await? {
                Some(_) => {
                    self.t.write(&key(num(k)), None)?;
                    "1".into()
                }
                None => "0".into(),
            },
            ["move", k, to] => match self.lock(view, num(k), LockMode::Update).await? {
                Some(row) => {
                    let (old, new) = (key(num(k)), key(num(to)));
                    self.t.write(&old, None)?;
                    let v = row.split_once('=').unwrap().1;
                    match self.t.insert_unique(&new, v.as_bytes()).await? {
                        Insert::Inserted => {
                            self.t.note_move(&old, &new)?;
                            "1".into()
                        }
                        Insert::Exists => {
                            self.t.fail_statement()?;
                            "23505".into()
                        }
                    }
                }
                None => "0".into(),
            },
            ["insert", k, v] => match self.t.insert_unique(&key(num(k)), v.as_bytes()).await? {
                Insert::Inserted => "1".into(),
                Insert::Exists => {
                    self.t.fail_statement()?;
                    "23505".into()
                }
            },
            _ => panic!("{op}"),
        })
    }

    /// Runs `op`; the session goes on in what it gives back, unless it is over.
    async fn run(mut self: Box<Self>, op: String) -> (Option<Box<Session>>, String) {
        match op.as_str() {
            "commit" => {
                let end = self.t.commit().await;
                (
                    None,
                    end.map_or_else(|e| e.sqlstate().into(), |_| "ok".into()),
                )
            }
            "rollback" => {
                self.t.rollback();
                (None, "ok".into())
            }
            "save" => {
                self.saved = Some(self.t.savepoint().unwrap());
                (Some(self), "ok".into())
            }
            "back" => {
                self.t.rollback_to(self.saved.unwrap()).unwrap();
                (Some(self), "ok".into())
            }
            op => {
                let got = self.statement(op).await;
                let got = got.unwrap_or_else(|e| {
                    // A check of the executor's own failed it: the engine does not know.
                    let _ = self.t.fail_statement();
                    e.sqlstate().into()
                });
                (Some(self), got)
            }
        }
    }
}

type Step = Pinned<(Option<Box<Session>>, String)>;

async fn poll(f: &mut Step) -> Option<(Option<Box<Session>>, String)> {
    match poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx))).await {
        Poll::Ready(got) => Some(got),
        Poll::Pending => None,
    }
}

/// Goes on with every step, letting whatever they wait for run, until all are done or `times`
/// polls each have passed: what each gave back.
async fn finish(steps: &mut [Step], times: u32) -> Vec<Option<(Option<Box<Session>>, String)>> {
    let mut got: Vec<_> = steps.iter().map(|_| None).collect();
    for _ in 0..times {
        for (f, got) in steps.iter_mut().zip(&mut got) {
            if got.is_none() {
                *got = poll(f).await;
            }
        }
        if got.iter().all(Option::is_some) {
            break;
        }
        tokio::task::yield_now().await;
    }
    got
}

/// Folds what is in memory, and compacts, once in a while.
async fn disturb(cell: &Cell, s: &Store, rng: &mut Option<Entropy>) {
    if let Some(rng) = rng
        && rng.chance(0.25)
    {
        cell.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
    }
}

async fn replay(history: &str, mut folds: Option<Entropy>) {
    let mut cell = Cell::default();
    let s = cell.open(small());
    let (name, steps) = history.split_once('\n').unwrap();
    let load = begin_with(&s, Isolation::ReadCommitted, Limits::default()).unwrap();
    for k in 0..8 {
        load.write(&key(k), Some(format!("{k}0").as_bytes()))
            .unwrap();
    }
    load.commit().await.unwrap();
    if folds.is_some() {
        cell.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
        assert_eq!(s.memory_bytes().unwrap(), 0, "every row is in files");
    }
    let mut idle: [Option<Box<Session>>; 4] = Default::default();
    let mut waiting: Vec<(usize, Step)> = Vec::new();
    let mut over = [None; 4];
    let mut steps = steps.lines().enumerate().peekable();
    while let Some((at, line)) = steps.next() {
        let here = || format!("{name}, step {}: {line}", at + 1);
        disturb(&cell, &s, &mut folds).await;
        if let Some(rows) = line.strip_prefix("= ") {
            let t = begin_with(&s, Isolation::ReadCommitted, Limits::default()).unwrap();
            let read = Box::new(Session {
                t,
                read_only: false,
                saved: None,
            });
            let (_, got) = read.run("scan 0 100".into()).await;
            assert_eq!(got, rows, "{}", here());
            continue;
        }
        let (step, want) = line.split_once(" -> ").unwrap();
        let (n, op) = step.split_once(' ').unwrap();
        let n: usize = n.parse().unwrap();
        if let Some(how) = op.strip_prefix("begin ") {
            let (level, read_only) = match how.strip_suffix(" ro") {
                Some(level) => (level, true),
                None => (how, false),
            };
            let mut o = BeginOptions::new(match level {
                "rc" => Isolation::ReadCommitted,
                "rr" => Isolation::RepeatableRead,
                _ => Isolation::Serializable,
            });
            o.read_only = read_only;
            let t = s.begin(o, Limits::default()).unwrap();
            idle[n] = Some(Box::new(Session {
                t,
                read_only,
                saved: None,
            }));
            continue;
        }
        if op == "." {
            // It ended with the statement before; those that did may have let each other go on.
            over[n] = Some(want);
            if steps
                .peek()
                .is_some_and(|(_, next)| next.contains(" . -> "))
            {
                continue;
            }
            // The engine wakes who waits in the order they came.
            let (done, still) = take(&mut waiting)
                .into_iter()
                .partition(|(n, _)| over[*n].is_some());
            waiting = still;
            let (ns, mut fs): (Vec<usize>, Vec<Step>) = Vec::into_iter(done).unzip();
            for (n, got) in ns.into_iter().zip(finish(&mut fs, 100_000).await) {
                let want = over[n].take().expect("it is over");
                let (session, got) = got.unwrap_or_else(|| panic!("{n} still waits: {}", here()));
                assert_eq!(got, want, "{n}: {}", here());
                idle[n] = session;
            }
        } else {
            let run = idle[n].take().expect("an open session").run(op.into());
            let mut f: [Step; 1] = [Box::pin(run)];
            let patience = if want == "wait" { 50 } else { 100_000 };
            match finish(&mut f, patience).await.remove(0) {
                None => {
                    assert_eq!(want, "wait", "it waits: {}", here());
                    let [f] = f;
                    waiting.push((n, f));
                }
                Some((session, got)) => {
                    assert_eq!(got, want, "{}", here());
                    idle[n] = session;
                }
            }
            if steps
                .peek()
                .is_some_and(|(_, next)| next.contains(" . -> "))
            {
                continue;
            }
        }
        for (n, f) in &mut waiting {
            assert!(poll(f).await.is_none(), "{n} waits no more: {}", here());
        }
    }
    assert!(waiting.is_empty() && over == [None; 4], "{name}");
}

/// Replays every history of `all`, `n` of them, whose number leaves `part` modulo `of`.
fn all((all, n): (&str, usize), folds: bool, part: usize, of: usize) {
    let histories: Vec<&str> = all.split("\n\n").collect();
    assert_eq!(histories.len(), n);
    run(async {
        for (i, h) in histories.iter().enumerate().skip(part).step_by(of) {
            replay(h, folds.then(|| Entropy::new(i as u64))).await;
        }
    });
}

#[test]
fn the_anomalies_of_each_level_are_postgres_s() {
    all(HERMITAGE, false, 0, 1);
}

#[test]
fn the_anomalies_of_each_level_are_postgres_s_over_files() {
    for _ in 0..4 {
        all(HERMITAGE, true, 0, 1);
    }
}

#[test]
fn random_histories_go_as_on_postgres() {
    all(RANDOM, false, 0, 1);
}

#[test]
fn random_histories_go_as_on_postgres_over_files_0() {
    all(RANDOM, true, 0, 2);
}

#[test]
fn random_histories_go_as_on_postgres_over_files_1() {
    all(RANDOM, true, 1, 2);
}
