//! Random transactions over three groups answer as they do over one, and so they do where each group has a
//! copy of every table (AC-105).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::Write;
use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use common::run;
use pscale_sim::Entropy;
use pscale_store::{At, Chunk, Ended, Pin, Store, StoreError, Txn};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::{self, ReadCommitted, RepeatableRead};
use pscale_txn::{LockMode, RowOp, RowOps, SPREAD, View};
use spanning::{apart, row, start};

/// The one whose tables lie in three groups, the one that has them all in its first, and the one that has
/// each in all three.
const DBS: [u64; SIDES] = [SPREAD | 9, SPREAD | 10, SPREAD | 11];
const SIDES: usize = 3;
const TABLES: u64 = 3;

/// A transaction of either database.
struct Side {
    db: u64,
    t: Txn,
    view: View,
    /// How often it read, which tells the copy to read.
    reads: Cell<u64>,
}

impl Side {
    fn new(db: u64, t: Txn, view: View) -> Self {
        Self {
            db,
            t,
            view,
            reads: Cell::new(0),
        }
    }

    /// Where the rows of `table` are written and locked.
    async fn at(&self, table: GroupId) -> At<'_> {
        let own = [table];
        // Each table has its first copy in another group.
        let all = [0, 1, 2].map(|i| 1 + (table - 1 + i) % TABLES);
        let groups = match self.db {
            db if db == DBS[0] => &own[..],
            db if db == DBS[1] => &[1],
            _ => &all,
        };
        let lock = || row(self.db, table, "");
        self.t.at_all(groups, lock).await.unwrap()
    }

    /// Where they are read: at each copy in turn.
    async fn near(&self, table: GroupId) -> At<'_> {
        if self.db != DBS[2] {
            return self.at(table).await;
        }
        self.reads.set(self.reads.get() + 1);
        self.t.at(1 + self.reads.get() % TABLES).await.unwrap()
    }

    fn key(&self, table: GroupId, k: &str) -> Vec<u8> {
        row(self.db, table, k)
    }

    fn statement(&mut self) {
        // A failed transaction refuses it, and whatever it is asked next.
        if self.t.statement().is_ok()
            && let Ok(v) = self.t.view()
        {
            self.view = v;
        }
    }
}

/// One operation of a statement.
#[derive(Clone, Debug)]
enum Do {
    Read(GroupId, String),
    Latest(GroupId, String),
    Wrote(GroupId, String),
    Scan(GroupId, bool),
    Lock(GroupId, String),
    Insert(GroupId, String, u8),
    Put(GroupId, String, Option<u8>),
    Many(GroupId, u8),
    Refer(GroupId, String),
    ReferAll(GroupId),
}

impl Do {
    fn random(r: &mut Entropy) -> Self {
        let table = 1 + r.below(TABLES);
        // The transaction's own rows, or those that others write.
        let mine = format!("m{}", r.below(5));
        let any = if r.chance(0.5) {
            mine.clone()
        } else {
            format!("o{}", r.below(4))
        };
        let v = r.below(200) as u8;
        match r.below(14) {
            0 | 1 => Do::Read(table, any),
            2 => Do::Latest(table, any),
            3 => Do::Wrote(table, mine),
            4 => Do::Scan(table, false),
            5 => Do::Scan(table, true),
            6 => Do::Lock(table, any),
            7 => Do::Insert(table, mine, v),
            8 | 9 => Do::Put(table, mine, Some(v)),
            10 => Do::Put(table, mine, None),
            11 => Do::Many(table, v),
            12 => Do::Refer(table, any),
            _ => Do::ReferAll(table),
        }
    }

    /// What it answers, in words.
    async fn run(&self, s: &Side, view: View) -> Result<String, StoreError> {
        let text = |v: Option<&[u8]>| format!("{v:?}");
        Ok(match self {
            Do::Read(t, k) => s.near(*t).await.read(view, &s.key(*t, k), text).await?,
            Do::Latest(t, k) => s.near(*t).await.read_latest(&s.key(*t, k), text).await?,
            Do::Wrote(t, k) => format!("{:?}", s.near(*t).await.wrote(&s.key(*t, k)).await?),
            Do::Scan(t, latest) => {
                let (from, to) = (s.key(*t, ""), s.key(*t, "z"));
                let (from, to) = (Included(&from[..]), Excluded(&to[..]));
                let mut c = Chunk::new();
                match latest {
                    true => s.near(*t).await.scan_latest(from, to, &mut c).await?,
                    false => s.near(*t).await.scan(view, from, to, &mut c).await?,
                }
                let rows = (0..c.len()).map(|i| (c.row(i).0[8..].to_vec(), c.row(i).1.to_vec()));
                format!("{:?}", rows.collect::<Vec<_>>())
            }
            Do::Lock(t, k) => {
                let k = s.key(*t, k);
                format!(
                    "{:?}",
                    s.at(*t)
                        .await
                        .lock_current(view, &k, LockMode::Update)
                        .await?
                )
            }
            Do::Insert(t, k, v) => {
                format!(
                    "{:?}",
                    s.at(*t).await.insert_unique(&s.key(*t, k), &[*v]).await?
                )
            }
            Do::Put(t, k, v) => {
                let (k, v) = (s.key(*t, k), v.map(|v| [v]));
                s.at(*t).await.write(&k, v.as_ref().map(|v| &v[..])).await?;
                String::new()
            }
            Do::Refer(t, k) => {
                format!(
                    "{:?}",
                    s.near(*t).await.refer(view, &s.key(*t, k), None).await?
                )
            }
            Do::ReferAll(t) => {
                let mut ops = RowOps::default();
                for k in ["m0", "o0", "m1", "o1", "m2", "o2", "m3", "o3"] {
                    ops.push(RowOp::Refer(&s.key(*t, k), None));
                }
                // Its own, which nobody else writes.
                for k in ["m0", "m1", "m2", "m3"] {
                    ops.push(RowOp::There(&s.key(*t, k)));
                }
                let (mut from, mut missing) = (0, Vec::new());
                while from < ops.len() {
                    let (done, r) = s.near(*t).await.run_rows(view, &ops, from).await;
                    r?;
                    // It stops too where it would have to wait: for a transaction that has committed, and
                    // whose end this copy has yet to hear of.
                    let there = match (done < ops.len()).then(|| ops.get(done)) {
                        Some(RowOp::Refer(k, _)) => s.near(*t).await.refer(view, k, None).await?,
                        now => now.is_none(),
                    };
                    if !there {
                        missing.push(done);
                    }
                    from = done + 1;
                }
                format!("{missing:?}")
            }
            Do::Many(t, v) => {
                let (mut ops, byte) = (RowOps::default(), [*v]);
                for i in 0..4 {
                    let k = s.key(*t, &format!("m{i}"));
                    ops.push(RowOp::Object(&k, LockMode::Update));
                    ops.push(match i {
                        0 => RowOp::Delete(&k),
                        3 => RowOp::Insert(&k, &byte),
                        _ => RowOp::Put(&k, &byte),
                    });
                }
                let (done, r) = s.at(*t).await.run_rows(view, &ops, 0).await;
                r?;
                format!("{done}")
            }
        })
    }
}

/// A view that outlived its statement, of all sides.
struct Portal {
    views: [View; SIDES],
    _pins: [Pin; SIDES],
    /// How many savepoints there were.
    depth: usize,
}

struct Program {
    sides: [Side; SIDES],
    portals: Vec<Portal>,
    /// The savepoints' handles.
    saves: Vec<[u32; SIDES]>,
    locked: BTreeSet<(GroupId, String)>,
}

impl Program {
    async fn ask(&mut self, op: &Do, views: [View; SIDES]) -> Result<String, StoreError> {
        let [a, b, c] = &self.sides;
        let x = op.run(a, views[0]).await;
        assert_eq!(x, op.run(b, views[1]).await, "{op:?}");
        assert_eq!(x, op.run(c, views[2]).await, "{op:?}, copied");
        if let Do::Lock(t, k) = op {
            self.locked.insert((*t, k.clone()));
        }
        x
    }

    /// The transaction failed: back to a savepoint, if there is one.
    fn recover(&mut self) -> bool {
        self.sides
            .iter()
            .for_each(|s| s.t.fail_statement().unwrap());
        self.back(self.saves.len().wrapping_sub(1))
    }

    fn back(&mut self, to: usize) -> bool {
        let Some(saves) = self.saves.get(to).copied() else {
            return false;
        };
        for (s, save) in self.sides.iter().zip(saves) {
            s.t.rollback_to(save).unwrap();
        }
        self.saves.truncate(to + 1);
        self.portals.retain(|p| p.depth <= to);
        true
    }
}

/// Others change a row in all databases.
async fn change(home: &Store, (t, k): (GroupId, &str), v: Option<u8>) {
    for db in DBS {
        let txn = start(home, db, ReadCommitted);
        let s = Side::new(db, txn, pscale_txn::Engine::newest());
        s.t.view().unwrap();
        let v = v.map(|v| [v]);
        let at = s.at(t).await;
        // As every writer does. The program may have referred to the row, which this mode allows.
        let lock = LockMode::NoKeyUpdate;
        at.lock_object(&s.key(t, k), lock).await.unwrap();
        at.write(&s.key(t, k), v.as_ref().map(|v| &v[..]))
            .await
            .unwrap();
        drop(at);
        assert_eq!(s.t.commit().await, Ok(Ended::Committed));
    }
}

async fn program(home: &Store, iso: Isolation, r: &mut Entropy) {
    let side = |db| {
        let t = start(home, db, iso);
        let view = t.view().unwrap();
        Side::new(db, t, view)
    };
    let mut p = Program {
        sides: DBS.map(side),
        portals: Vec::new(),
        saves: Vec::new(),
        locked: BTreeSet::new(),
    };
    for _ in 0..1 + r.below(40) {
        let views = |p: &Program| p.sides.each_ref().map(|s| s.view);
        match r.below(12) {
            0 => {
                let saves = p.sides.each_ref().map(|s| s.t.savepoint().unwrap());
                p.saves.push(saves);
            }
            1 if !p.saves.is_empty() => {
                let to = r.below(p.saves.len() as u64) as usize;
                p.back(to);
            }
            2 if !p.saves.is_empty() => {
                let to = r.below(p.saves.len() as u64) as usize;
                for (s, save) in p.sides.iter().zip(p.saves[to]) {
                    s.t.release(save).unwrap();
                }
                p.saves.truncate(to);
                // They belong to the block around it now.
                p.portals.iter_mut().for_each(|q| q.depth = q.depth.min(to));
            }
            3 => {
                p.sides.iter_mut().for_each(Side::statement);
                let views = views(&p);
                let pins = [0, 1, 2].map(|i| p.sides[i].t.pin(views[i]).unwrap());
                p.portals.push(Portal {
                    views,
                    _pins: pins,
                    depth: p.saves.len(),
                });
            }
            4 | 5 if !p.portals.is_empty() => {
                let i = r.below(p.portals.len() as u64) as usize;
                let views = p.portals[i].views;
                let table = 1 + r.below(TABLES);
                let k = format!("{}{}", if r.chance(0.5) { "m" } else { "o" }, r.below(4));
                p.ask(&Do::Scan(table, false), views).await.unwrap();
                p.ask(&Do::Read(table, k), views).await.unwrap();
                if r.chance(0.3) {
                    p.portals.remove(i);
                }
            }
            6 => {
                let (t, k) = (1 + r.below(TABLES), format!("o{}", r.below(4)));
                let v = (!r.chance(0.3)).then(|| r.below(200) as u8);
                if !p.locked.contains(&(t, k.clone())) {
                    change(home, (t, &k), v).await;
                }
            }
            _ => {
                p.sides.iter_mut().for_each(Side::statement);
                for _ in 0..1 + r.below(3) {
                    let op = Do::random(r);
                    let now = views(&p);
                    if p.ask(&op, now).await.is_err() {
                        if !p.recover() {
                            // Nothing goes on but the end.
                            let e = p.sides.each_ref().map(|s| s.t.savepoint().is_err());
                            assert_eq!(e, [true; SIDES]);
                            for s in &p.sides {
                                assert_eq!(s.t.commit().await, Ok(Ended::RolledBack));
                            }
                            return;
                        }
                        break;
                    }
                }
            }
        }
    }
    p.portals.clear();
    if r.chance(0.3) {
        p.sides.iter().for_each(|s| s.t.rollback());
    } else {
        for s in &p.sides {
            assert_eq!(s.t.commit().await, Ok(Ended::Committed));
        }
    }
}

/// All databases hold the same, and so does each copy.
async fn compare(home: &Store) {
    let mut all = Vec::new();
    for db in DBS {
        let t = start(home, db, ReadCommitted);
        let view = t.view().unwrap();
        let s = Side::new(db, t, view);
        for _ in 0..if db == DBS[2] { TABLES } else { 1 } {
            let mut rows = Vec::new();
            for table in 1..=TABLES {
                rows.push(Do::Scan(table, false).run(&s, view).await.unwrap());
                // Three tables would be read at the same three copies each time.
                s.reads.set(s.reads.get() + u64::from(table == TABLES));
            }
            all.push(rows);
        }
    }
    assert!(all.iter().all(|rows| *rows == all[0]), "{all:?}");
}

/// Programs one after another in one world, which begins anew before every seed that 500 divides.
fn sweep(seeds: std::ops::Range<u64>) {
    let mut from = seeds.start;
    while from < seeds.end {
        let to = seeds.end.min((from / 500 + 1) * 500);
        run(in_one_world(from..to));
        from = to;
    }
}

async fn in_one_world(seeds: std::ops::Range<u64>) {
    let (mut w, leaders) = apart(3);
    for seed in seeds {
        let _ = writeln!(std::io::stderr(), "seed {seed}");
        let mut r = Entropy::new(seed);
        let iso = [ReadCommitted, RepeatableRead][(seed % 2) as usize];
        // The world stands still but for what the program waits for.
        let home = w.store(leaders[0], 1);
        w.until(async {
            program(&home, iso, &mut r).await;
            compare(&home).await;
        })
        .await;
        // The end of a part on another node is not waited for: its locks are gone a little later,
        // and a batch of writes stops where it would have to wait.
        w.run(Duration::from_millis(30));
    }
}

#[test]
fn random_programs_over_three_groups_answer_as_over_one() {
    sweep(0..150);
}

/// `SEEDS=a..b`.
#[test]
#[ignore = "long"]
fn random_programs_long() {
    let seeds = std::env::var("SEEDS").unwrap_or("0..5000".into());
    let (a, b) = seeds.split_once("..").unwrap();
    sweep(a.parse().unwrap()..b.parse().unwrap());
}
