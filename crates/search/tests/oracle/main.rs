//! AC-57: whatever happens to three nodes, a search finds what a scan of the same transaction does.

#[path = "../../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "../../../store/tests/common/mod.rs"]
mod common;
#[path = "../index/rows.rs"]
#[allow(dead_code)]
mod rows;
#[path = "../../../store/tests/spanning/mod.rs"]
mod spanning;
mod world;

use std::collections::BTreeMap;

use pscale_raft::NodeId;
use pscale_store::{StoreError, Txn};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::View;
use world::{Found, HOME, World, row_key};

/// How often what came of searches.
#[derive(Default, Debug)]
struct Tally {
    right: u64,
    refused: u64,
    waits: u64,
    over: u64,
}

impl Tally {
    fn add(&mut self, found: Found) {
        match found {
            Found::Right => self.right += 1,
            Found::Refused => self.refused += 1,
            Found::Waits => self.waits += 1,
            Found::Over => self.over += 1,
        }
    }
}

/// Some writes, of which some are taken back; in half of the transactions also to the other group.
async fn write(
    txn: &Txn,
    plan: &[(u64, Option<u64>)],
    undo: bool,
    both: bool,
) -> Result<(), StoreError> {
    let home = txn.at(HOME).await?;
    let half = plan.len() / 2;
    let put = async |plan: &[(u64, Option<u64>)]| {
        for (n, seed) in plan {
            let value = seed.map(u64::to_be_bytes);
            home.write(&row_key(HOME, *n), value.as_ref().map(|v| &v[..]))
                .await?;
        }
        Ok::<_, StoreError>(())
    };
    put(&plan[..half]).await?;
    let savepoint = txn.savepoint()?;
    put(&plan[half..]).await?;
    if undo {
        txn.rollback_to(savepoint)?;
    }
    if both {
        let there = txn.at(HOME + 1).await?;
        for (n, _) in plan {
            there.write(&row_key(HOME + 1, *n), Some(b"other")).await?;
        }
    }
    Ok(())
}

/// A transaction that goes on reading as of long ago.
struct Old {
    node: NodeId,
    txn: Txn,
    view: View,
}

async fn history(seed: u64) -> Tally {
    let mut w = World::new(seed);
    let mut wanted = BTreeMap::from([(1, 1)]);
    w.wants(&wanted);
    let mut tally = Tally::default();
    let mut old: Vec<Old> = Vec::new();
    for _ in 0..120 {
        let ms = w.rng.next(40);
        w.run(ms).await;
        let Some(node) = w.leader() else {
            w.run(200).await;
            continue;
        };
        w.tell(node);
        match w.rng.next(60) {
            0..28 => {
                let txn = spanning::begin(&w.w, node, ReadCommitted);
                let n = 1 + w.rng.next(12);
                let one = |rng: &mut rows::Rng| {
                    (rng.next(80), (!rng.one_in(4)).then(|| rng.next(u64::MAX)))
                };
                let plan: Vec<_> = (0..n).map(|_| one(&mut w.rng)).collect();
                let (undo, both) = (w.rng.one_in(4), w.rng.one_in(3));
                let wrote = w.until(write(&txn, &plan, undo, both)).await;
                if !matches!(wrote, Some(Ok(()))) || w.rng.one_in(6) {
                    txn.rollback();
                    continue;
                }
                let commit = async move {
                    let _ = txn.commit().await;
                };
                w.flying.push((node, Box::pin(commit)));
            }
            28..50 => {
                let iso = [ReadCommitted, RepeatableRead, Serializable][w.rng.next(3) as usize];
                let txn = spanning::begin(&w.w, node, iso);
                let Ok(view) = txn.view() else { continue };
                let id = 1 + w.rng.next(3);
                if wanted.contains_key(&id) {
                    tally.add(w.search(node, &txn, view, id).await);
                }
                if iso != ReadCommitted && w.rng.one_in(3) {
                    old.push(Old { node, txn, view });
                }
            }
            50..53 if !old.is_empty() => {
                let at = w.rng.next(old.len() as u64) as usize;
                let o = old.swap_remove(at);
                if w.w.is_up(o.node) {
                    // It may be from before the index: that is no refusal that counts.
                    let id = 1 + w.rng.next(3);
                    w.search(o.node, &o.txn, o.view, id).await;
                }
            }
            53 | 54 => {
                let id = 1 + w.rng.next(3);
                match w.rng.next(3) {
                    0 => drop(wanted.remove(&id)),
                    1 => drop(wanted.entry(id).and_modify(|v| *v += 1)),
                    _ => drop(wanted.entry(id).or_insert(1)),
                }
                w.wants(&wanted);
            }
            55 | 56 if w.away.is_empty() => {
                let id = if w.rng.one_in(3) {
                    1 + w.rng.next(3)
                } else {
                    node
                };
                let (crash, ms) = (w.rng.one_in(2), 100 + w.rng.next(3_000));
                if crash {
                    old.retain(|o| o.node != id);
                }
                w.lose(id, crash, ms);
            }
            57 => {
                let ms = w.rng.next(1_000);
                w.fail(ms);
            }
            58 => {
                let ms = w.rng.next(500);
                w.revoke(ms);
            }
            _ => {
                let ms = w.rng.next(6_000);
                w.run(ms).await;
            }
        }
    }
    drop(old);
    // Once all is well every index answers, after the longest wait there can be by now.
    for id in wanted.keys() {
        let mut found = Found::Over;
        for _ in 0..600 {
            w.run(200).await;
            let Some(node) = w.leader() else { continue };
            w.tell(node);
            let txn = spanning::begin(&w.w, node, RepeatableRead);
            let Ok(view) = txn.view() else { continue };
            found = w.search(node, &txn, view, *id).await;
            if found == Found::Right {
                break;
            }
        }
        assert_eq!(found, Found::Right, "seed {seed}: index {id} never answers");
    }
    tally
}

/// Runs `f` on a clock that only [`World::run`] moves.
fn run<F: Future>(f: F) -> F::Output {
    let mut b = tokio::runtime::Builder::new_current_thread();
    b.enable_time()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(f)
}

/// A quarter of the histories: the quarters run side by side. `SEEDS` says how many there are, `FROM` the
/// first.
#[expect(clippy::print_stderr, reason = "a run tells what it found")]
fn histories(quarter: u64) {
    let env = |name, or| std::env::var(name).map_or(or, |s| s.parse().unwrap());
    let (from, seeds) = (env("FROM", 0), env("SEEDS", 80));
    let mut all = Tally::default();
    for seed in (from + quarter..from + seeds).step_by(4) {
        let one = run(history(seed));
        all.right += one.right;
        all.refused += one.refused;
        all.waits += one.waits;
        all.over += one.over;
    }
    // For whoever runs many.
    eprintln!("{all:?}");
    let asked = all.right + all.refused + all.waits + all.over;
    assert!(20 * all.refused <= asked, "{all:?}");
    assert!(2 * all.right >= asked, "{all:?}");
}

#[test]
fn a_search_finds_what_a_scan_does_first() {
    histories(0);
}

#[test]
fn a_search_finds_what_a_scan_does_second() {
    histories(1);
}

#[test]
fn a_search_finds_what_a_scan_does_third() {
    histories(2);
}

#[test]
fn a_search_finds_what_a_scan_does_fourth() {
    histories(3);
}
