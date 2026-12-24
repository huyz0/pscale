//! What goes on beside a merge or a seal, and beside another instance: on threads, for only they
//! come between what one call does.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use pscale_blob::Faults;
use pscale_search::index::Build;
use pscale_search::{Definition, IndexError, Memory, Refused};

use crate::rows::{Rng, change, definition};
use crate::table::{KEY, Mine, Table};
use crate::world::Changes;

/// Stops the writer of one segment until told to go on.
pub struct Gate {
    pub armed: AtomicBool,
    pub there: Barrier,
    pub on: Barrier,
}

impl Gate {
    fn new() -> (Arc<Self>, Definition) {
        Self::on(definition())
    }

    pub fn on(definition: Definition) -> (Arc<Self>, Definition) {
        let gate = Arc::new(Gate {
            armed: AtomicBool::new(false),
            there: Barrier::new(2),
            on: Barrier::new(2),
        });
        let of = Arc::clone(&gate);
        let definition = definition.with_writer(move |_| {
            if of.armed.swap(false, Ordering::SeqCst) {
                of.there.wait();
                of.on.wait();
            }
            Ok(())
        });
        (gate, definition)
    }
}

/// The instance that leads the bucket, and one that only follows.
fn pair(table: &Table) -> (Mine, Mine) {
    let set = table.set();
    (table.open(0, &set), table.open(1, &set))
}

/// Commits, folds and searches go on while a merge writes. A segment of another instance waits.
#[test]
fn a_merge_holds_nothing_up() {
    let (gate, definition) = Gate::new();
    let table = Table::new(definition);
    let mut rng = Rng(77);
    let (a, b) = pair(&table);
    let both = [&a, &b];
    let mut fold = |i: usize, by: &Mine| {
        for _ in 0..6 {
            table.commit(&both, &mut rng);
        }
        let position = table.freeze(&both);
        table.fold(i, by, position, 0).unwrap();
    };
    for _ in 0..3 {
        fold(0, &a);
        table.follow(0, &a).unwrap();
        table.follow(1, &b).unwrap();
    }
    gate.armed.store(true, Ordering::SeqCst);
    let mut rng = Rng(78);
    thread::scope(|s| {
        let merge = s.spawn(|| table.merge(0, &a, 0..2, 0));
        gate.there.wait();
        fold(0, &a);
        // Its own segment it has.
        table.follow(0, &a).unwrap();
        table.follow(1, &b).unwrap();
        fold(1, &b);
        assert!(matches!(table.follow(0, &a), Err(IndexError::Busy)));
        let ts = table.shared().ts;
        table.check(&a, ts, &mut rng).unwrap();
        gate.on.wait();
        merge.join().unwrap().unwrap();
    });
    table.follow(0, &a).unwrap();
    table.add_merged(0, &a).unwrap();
    let count = table.set().get(KEY).unwrap().segments.len();
    assert_eq!(count, 4);
    let ts = table.shared().ts;
    for (i, mine) in both.into_iter().enumerate() {
        table.follow(i, mine).unwrap();
        table.check(mine, ts, &mut rng).unwrap();
    }
    table.check_sets(&mut rng);
}

/// The end of a build waits for a merge too, also if there were no rows before it.
#[test]
fn the_end_of_a_build_waits_for_a_merge() {
    let (gate, definition) = Gate::new();
    let table = Table::new(definition);
    let build = table.shared().set.rebuild(KEY, b"1", 0, 0).unwrap();
    let mut rng = Rng(81);
    let a = table.open(0, &table.set());
    for _ in 0..2 {
        table.commit(&[&a], &mut rng);
        let position = table.freeze(&[&a]);
        table.fold(0, &a, position, 0).unwrap();
        table.follow(0, &a).unwrap();
    }
    gate.armed.store(true, Ordering::SeqCst);
    thread::scope(|s| {
        let merge = s.spawn(|| table.merge(0, &a, 0..2, 0));
        gate.there.wait();
        built(&table, build, 0);
        let followed = table.follow(0, &a);
        gate.on.wait();
        assert!(matches!(followed, Err(IndexError::Busy)), "{followed:?}");
        merge.join().unwrap().unwrap();
    });
    assert_eq!(a.index.state(), Err(Refused::Building));
    table.follow(0, &a).unwrap();
    let ts = table.shared().ts;
    table.check(&a, ts, &mut rng).unwrap();
    assert!(table.add_merged(0, &a).unwrap());
    table.check_sets(&mut rng);
}

/// The set takes a merge of windows, and then the end of the build, before the instance looks.
#[test]
fn a_build_ends_after_a_merge_beside_it() {
    let table = Table::new(definition());
    let mut rng = Rng(82);
    let old = table.open(0, &table.set());
    for _ in 0..4 {
        table.commit(&[&old], &mut rng);
    }
    let before = table.shared().ts;
    let at = table.freeze(&[&old]);
    table.fold(0, &old, at, 0).unwrap();
    let build = table.shared().set.rebuild(KEY, b"1", before, at).unwrap();
    let a = table.open(0, &table.set());
    for _ in 0..2 {
        table.commit(&[&a], &mut rng);
        let position = table.freeze(&[&a]);
        table.fold(0, &a, position, 0).unwrap();
        table.follow(0, &a).unwrap();
    }
    table.merge(0, &a, 0..2, 0).unwrap();
    assert!(table.add_merged(0, &a).unwrap());
    built(&table, build, before);
    for _ in 0..2 {
        table.follow(0, &a).unwrap();
        let ts = table.shared().ts;
        table.check(&a, ts, &mut rng).unwrap();
        assert!(!table.add_merged(0, &a).unwrap(), "the set has it");
        table.commit(&[&a], &mut rng);
        let position = table.freeze(&[&a]);
        table.fold(0, &a, position, 0).unwrap();
    }
    table.check_sets(&mut rng);
}

/// Of two that sealed one window the set has one's segment. The other is opened again.
#[test]
fn a_window_that_another_sealed_first_is_lost() {
    let table = Table::new(definition());
    let mut rng = Rng(83);
    let (a, b) = pair(&table);
    table.commit(&[&a, &b], &mut rng);
    let position = table.freeze(&[&a, &b]);
    a.index.seal(position, 0).unwrap();
    assert!(table.fold(1, &b, position, 0).unwrap());
    table.follow(1, &b).unwrap();
    assert!(matches!(table.follow(0, &a), Err(IndexError::Stale(_))));
    assert_eq!(a.index.state(), Err(Refused::Behind));
}

/// Commits, the ends of windows and searches go on while a seal writes.
#[test]
fn a_seal_holds_nothing_up() {
    let (gate, definition) = Gate::new();
    let table = Table::new(definition);
    let mut rng = Rng(79);
    let (a, _) = pair(&table);
    for _ in 0..6 {
        table.commit(&[&a], &mut rng);
    }
    let first = table.freeze(&[&a]);
    gate.armed.store(true, Ordering::SeqCst);
    thread::scope(|s| {
        let fold = s.spawn(|| table.fold(0, &a, first, 0));
        gate.there.wait();
        let ts = table.commit(&[&a], &mut rng);
        table.freeze(&[&a]);
        table.check(&a, ts, &mut rng).unwrap();
        assert!(matches!(table.follow(0, &a), Err(IndexError::Busy)));
        gate.on.wait();
        fold.join().unwrap().unwrap();
    });
    table.follow(0, &a).unwrap();
    let last = table.freeze(&[&a]);
    table.fold(0, &a, last, 0).unwrap();
    table.follow(0, &a).unwrap();
    let ts = table.shared().ts;
    table.check(&a, ts, &mut rng).unwrap();
    table.check_sets(&mut rng);
}

/// Instances that are current take over each other's segments, merges and builds as they are: none
/// is opened again.
#[test]
fn an_instance_takes_over_what_another_wrote() {
    for seed in 1..=6 {
        let table = Table::new(definition());
        let mut rng = Rng(seed * 0x9E37_79B9);
        let mut both = pair(&table);
        for step in 0..60 {
            let (a, b) = (&both.0, &both.1);
            table.commit(&[a, b], &mut rng);
            let i = rng.next(2) as usize;
            let by = [a, b][i];
            match rng.next(6) {
                0 | 1 => {
                    let position = table.freeze(&[a, b]);
                    table.fold(i, by, position, 0).unwrap();
                }
                2 => {
                    let count = by.index.segments(0).unwrap().len();
                    let first = rng.next(count as u64 + 1) as usize;
                    let of = first..(first + 3).min(count);
                    if !of.is_empty() && table.merge(i, by, of, 0).is_ok() {
                        table.add_merged(i, by).unwrap();
                    }
                }
                3 if step % 3 == 0 => {
                    let (build, before) = {
                        let mut shared = table.shared();
                        let (ts, at) = (shared.ts, shared.set.position());
                        (shared.set.rebuild(KEY, b"1", ts, at).unwrap(), ts)
                    };
                    let set = table.set();
                    both = (table.open(0, &set), table.open(1, &set));
                    let (a, b) = (&both.0, &both.1);
                    table.commit(&[a, b], &mut rng);
                    built(&table, build, before);
                    for (i, mine) in [a, b].into_iter().enumerate() {
                        assert_eq!(mine.index.state(), Err(Refused::Building));
                        table.follow(i, mine).unwrap();
                        assert_eq!(mine.index.state(), Ok(()));
                    }
                }
                _ => {}
            }
            let ts = table.shared().ts;
            for (i, mine) in [&both.0, &both.1].into_iter().enumerate() {
                table.follow(i, mine).unwrap();
                table.check(mine, ts, &mut rng).unwrap();
            }
        }
        table.check_sets(&mut rng);
    }
}

/// Writes the rows that a reader at `before` sees, and completes the index with them.
fn built(table: &Table, build: u64, before: u64) {
    let memory = Memory::new(64 << 20);
    let mut of = Build::new(&table.room(2, &memory), &table.definition, None).unwrap();
    let rows: Vec<_> = {
        let shared = table.shared();
        let seen = |(k, versions): (&u64, &Changes)| {
            let (ts, row) = versions.iter().rev().find(|(t, _)| *t <= before)?;
            row.as_ref()?;
            Some((*ts, vec![change(&(*k, row.clone()))]))
        };
        shared.rows.iter().filter_map(seen).collect()
    };
    // The rows of a commit go together.
    let mut by_commit: BTreeMap<u64, Vec<_>> = BTreeMap::new();
    for (ts, row) in rows {
        by_commit.entry(ts).or_default().extend(row);
    }
    for (ts, rows) in by_commit {
        of.add(ts, rows).unwrap();
    }
    let edit = table.edit(
        2,
        |pack| of.write(pack),
        |set, segment| {
            let segments = segment.into_iter().collect();
            set.complete(KEY, build, segments).unwrap();
            true
        },
    );
    edit.unwrap();
}

/// An instance that cannot read what another wrote, or has no room for it, goes on without, and
/// takes it over later.
#[test]
fn a_segment_that_cannot_be_read_is_taken_over_later() {
    let mut table = Table::new(definition());
    let mut rng = Rng(80);
    let (a, b) = pair(&table);
    for round in 0..2 {
        table.commit(&[&a, &b], &mut rng);
        let position = table.freeze(&[&a, &b]);
        table.fold(0, &a, position, 0).unwrap();
        table.follow(0, &a).unwrap();
        let ts = table.shared().ts;
        let refused = if round == 0 {
            let down = Faults {
                server_error: 1.0,
                ..Faults::NONE
            };
            table.world.store_faults(down);
            let refused = table.follow(1, &b);
            table.world.store_faults(Faults::NONE);
            assert!(
                matches!(refused, Err(IndexError::Storage(_))),
                "{refused:?}"
            );
            refused
        } else {
            let left = (64 << 20) - b.memory.used();
            let _all = b.memory.hold(left).unwrap();
            let refused = table.follow(1, &b);
            assert!(matches!(refused, Err(IndexError::Memory)), "{refused:?}");
            refused
        };
        assert!(refused.is_err());
        table.check(&b, ts, &mut rng).unwrap();
        table.follow(1, &b).unwrap();
        assert_eq!(b.index.segments(0).unwrap().len(), round + 1);
        table.check(&b, ts, &mut rng).unwrap();
    }
}

/// Has the other threads end when this one panics.
struct Ends<'a>(&'a AtomicBool);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

/// Commits, folds, merges and searches at once: every answer is right, no instance is lost, and
/// each set there was gives an index that is right.
#[test]
fn all_at_once_is_right() {
    for seed in 1..=6 {
        all_at_once(seed, &Table::new(definition()));
    }
}

/// The same while large segments are read by page, those that this instance wrote itself from when the
/// set has them.
#[test]
fn all_at_once_is_right_by_page() {
    for seed in 1..=3 {
        all_at_once(seed, &Table::wide());
    }
}

fn all_at_once(seed: u64, table: &Table) {
    let mine = table.open(0, &table.set());
    let (applied, frozen) = (AtomicU64::new(0), AtomicU64::new(0));
    let done = AtomicBool::new(false);
    let (searches, merges) = (AtomicU64::new(0), AtomicU64::new(0));
    let rng = |n: u64| Rng(seed * 100 + n);
    let goes_on = || {
        thread::yield_now();
        !done.load(Ordering::SeqCst)
    };
    let old = |rng: &mut Rng| {
        let ts = applied.load(Ordering::SeqCst);
        ts.saturating_sub(4 + rng.next(4))
    };
    thread::scope(|s| {
        s.spawn(|| {
            let _ends = Ends(&done);
            let mut rng = rng(1);
            while goes_on() {
                let last = frozen.load(Ordering::SeqCst);
                let set = table.set();
                if last > set.position() || set.get(KEY).unwrap().behind {
                    let to = match set.get(KEY).unwrap().behind {
                        true => set.position(),
                        false => last,
                    };
                    let horizon = old(&mut rng);
                    table.fold(0, &mine, to, horizon).unwrap();
                }
            }
        });
        s.spawn(|| {
            let _ends = Ends(&done);
            let mut rng = rng(2);
            while goes_on() {
                let count = mine.index.segments(0).unwrap().len();
                if count == 0 {
                    continue;
                }
                let first = rng.next(count as u64) as usize;
                let of = first..(first + 1 + rng.next(3) as usize).min(count);
                match table.merge(0, &mine, of, old(&mut rng)) {
                    // The last one may have gone to a set that went on.
                    Ok(()) | Err(IndexError::Stale(_)) => {
                        if table.add_merged(0, &mine).unwrap() {
                            merges.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(e) => panic!("{e:?}"),
                }
            }
        });
        for n in 3..5 {
            let (rng, goes_on, done) = (&rng, &goes_on, &done);
            let (applied, searches, table, mine) = (&applied, &searches, &table, &mine);
            s.spawn(move || {
                let _ends = Ends(done);
                let mut rng = rng(n);
                while goes_on() {
                    let ts = applied.load(Ordering::SeqCst);
                    match table.check(mine, ts - rng.next(3).min(ts), &mut rng) {
                        Ok(()) => drop(searches.fetch_add(1, Ordering::Relaxed)),
                        Err(IndexError::Refused(Refused::TooOld)) => {}
                        Err(e) => panic!("{e:?}"),
                    }
                }
            });
        }
        // Commits, windows and edits come one at a time.
        let _ends = Ends(&done);
        let mut rng = rng(5);
        let follow = || match table.follow(0, &mine) {
            Ok(()) | Err(IndexError::Busy) => {}
            Err(e) => panic!("{e:?}"),
        };
        // On a busy machine the others may take longer than 200 commits do.
        let enough = || {
            let merges = merges.load(Ordering::Relaxed);
            let edits = table.shared().sets.len() as u64;
            merges > 5 && edits > merges + 5 && searches.load(Ordering::Relaxed) > 10
        };
        for _ in (0..).take_while(|n| *n < 200 || (*n < 20_000 && !enough())) {
            let ts = table.commit(&[&mine], &mut rng);
            applied.store(ts, Ordering::SeqCst);
            if rng.one_in(4) {
                frozen.store(table.freeze(&[&mine]), Ordering::SeqCst);
            }
            follow();
            while goes_on() && frozen.load(Ordering::SeqCst) > table.set().position() + 20 {
                follow();
                thread::yield_now();
            }
        }
        done.store(true, Ordering::SeqCst);
    });
    table.follow(0, &mine).unwrap();
    let mut rng = rng(6);
    let ts = applied.load(Ordering::SeqCst);
    table.check(&mine, ts, &mut rng).unwrap();
    table.check_sets(&mut rng);
    let edits = table.shared().sets.len();
    let [searches, merges] = [searches, merges].map(AtomicU64::into_inner);
    crate::say(&format!(
        "{edits} edits, {merges} of them merges, {searches} searches"
    ));
    assert!(merges > 5 && edits as u64 > merges + 5 && searches > 10);
}
