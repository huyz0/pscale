//! An index whose segments are read by page: what a read that fails does, what becomes of a segment that
//! was written here, and a revoke beside searches.

use std::fs::File;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use std::{env, iter, thread};

use lucene_mvcc::Snapshot;
use lucene_search::reader::LeafReader;
use pscale_blob::{Op, block_on};
use pscale_search::{Files, IndexError, Memory, Refused, Room, SearchIndex};

use crate::beside::Gate;
use crate::node::cache;
use crate::rows::{Rng, Row, change, define};
use crate::table::{KEY, Mine, Table};

/// Commits rows and seals them, `segments` times, by the first instance.
fn filled(segments: usize, rng: &mut Rng) -> (Table, Mine) {
    let table = Table::wide();
    let mine = table.open(0, &table.set());
    for _ in 0..segments {
        fill(&table, &mine, rng);
        table.follow(0, &mine).unwrap();
    }
    (table, mine)
}

fn fill(table: &Table, mine: &Mine, rng: &mut Rng) {
    for _ in 0..6 {
        table.commit(&[mine], rng);
    }
    let position = table.freeze(&[mine]);
    assert!(table.fold(0, mine, position, 0).unwrap());
}

/// AC-34, AC-35: each page of an index is damaged in turn. A search that needs it fails, one that does not is
/// right, and commits and seals go on. Once the store has it right, so has every search.
#[test]
fn a_page_that_cannot_be_read_fails_searches_alone() {
    let mut rng = Rng(91);
    let (table, _) = filled(3, &mut rng);
    let (w, set) = (&table.world, table.set());
    let (mut pages, mut failed) = (0, 0);
    let last = table.shared().ts;
    for segment in &set.get(KEY).unwrap().segments {
        let region = segment.at.region;
        assert!(region.paged > 0, "{region:?}");
        for block in region.blocks().skip(region.head()) {
            let key = segment.at.pack.key();
            let right = w.store.peek(&key).unwrap();
            let mut wrong = right.to_vec();
            wrong[block.offset as usize + block.len as usize / 2] ^= 1;
            w.store.poke(&key, wrong.into());

            let cache = cache(&w.time, &w.store, pages, 64 << 20);
            let mine = table.open_in(&cache, &set);
            let mut check = |ts| table.check(&mine, ts, &mut rng);
            let found = [last, last - 4].map(&mut check);
            let fetched = mine.usage().fetched;
            assert_eq!(mine.index.state(), Ok(()));
            mine.index.apply(last + 1, vec![]).unwrap();
            mine.index.freeze(set.position() + 1).unwrap();
            mine.index.seal(set.position() + 1, 0).unwrap();
            assert_eq!(mine.usage().fetched, fetched);
            pages += 1;
            failed += u64::from(found[0].is_err());
            for found in found {
                assert!(
                    matches!(found, Ok(()) | Err(IndexError::Storage(_))),
                    "{found:?}"
                );
            }

            // A fetch that has the wrong ones still.
            mine.usage();
            w.store.poke(&key, right);
            for ts in [last, last - 4] {
                check(ts).unwrap();
            }
        }
    }
    // Pages that are in the heads too are not read at all.
    crate::say(&format!("{failed} of {pages} pages fail a search"));
    assert!(failed * 4 > pages && failed < pages);
}

/// Damages all that the segments of the set have by page.
fn without_pages(table: &Table) {
    let (w, set) = (&table.world, table.set());
    for segment in &set.get(KEY).unwrap().segments {
        let (region, key) = (segment.at.region, segment.at.pack.key());
        let mut wrong = w.store.peek(&key).unwrap().to_vec();
        for block in region.blocks().skip(region.head()) {
            wrong[block.offset as usize..][..block.len as usize].fill(0);
        }
        w.store.poke(&key, wrong.into());
    }
}

/// A search beside a [`SearchIndex::follow`](pscale_search::SearchIndex::follow) that takes over many
/// segments, with no page to be had: right as long as it reads none of them, and refused from then on.
#[test]
fn a_search_beside_new_segments_watches_them() {
    let mut rng = Rng(96);
    let table = Table::wide();
    let (mine, late) = (table.open(0, &table.set()), table.open(1, &table.set()));
    let other = table.open(2, &table.set());
    for _ in 0..8 {
        for _ in 0..3 {
            table.commit(&[&mine, &late, &other], &mut rng);
        }
        let position = table.freeze(&[&mine, &late, &other]);
        assert!(table.fold(0, &mine, position, 0).unwrap());
        table.follow(0, &mine).unwrap();
    }
    without_pages(&table);
    table.follow(2, &other).unwrap();
    let (ts, followed) = (table.shared().ts, AtomicBool::new(false));
    thread::scope(|s| {
        for n in 0..3 {
            let (late, followed) = (&late, &followed);
            s.spawn(move || {
                // One row's bytes, so that as many searches as can be begin meanwhile.
                let read = |s: &Snapshot| {
                    let segments = s.columns(&["raw"], None)?;
                    let reader = segments[n % segments.len()].reader();
                    let mut raw = reader.binary_doc_values("raw")?.unwrap();
                    assert!(raw.advance_exact(reader.max_doc / 2)?);
                    Ok(raw.binary_value().iter().any(|b| *b != 0))
                };
                while !followed.load(Ordering::SeqCst) {
                    let found = late.index.search(ts, read);
                    let right = matches!(found, Ok(true) | Err(IndexError::Storage(_)));
                    assert!(right, "{found:?}");
                }
            });
        }
        table.follow(1, &late).unwrap();
        followed.store(true, Ordering::SeqCst);
    });
    assert!(table.check(&late, ts, &mut rng).is_err());
    // Neither those that take segments over read a page, nor who has its own in another place now.
    assert_eq!((mine.usage().fetched, other.usage().fetched), (0, 0));
}

/// Pages that are closed while a merge writes, by no revoke: the keys of the rows come from heads, which are
/// zeros then, so what it wrote goes nowhere.
#[test]
fn a_merge_ends_with_the_pages() {
    let (gate, definition) = Gate::on(define(true));
    let mut rng = Rng(100);
    let table = Table::wide_with(definition);
    let mine = table.open(0, &table.set());
    for _ in 0..2 {
        fill(&table, &mine, &mut rng);
        table.follow(0, &mine).unwrap();
    }
    gate.armed.store(true, Ordering::SeqCst);
    thread::scope(|s| {
        let merge = s.spawn(|| table.merge(0, &mine, 0..2, 0));
        gate.there.wait();
        mine.pages.as_ref().unwrap().close();
        gate.on.wait();
        let merged = merge.join().unwrap();
        assert!(merged.is_err());
    });
    assert!(table.add_merged(0, &mine).is_err());
}

/// AC-38: searches on several threads over fewer pages than one of them needs.
#[test]
fn searches_share_few_pages() {
    let mut rng = Rng(101);
    let (table, mine) = filled(3, &mut rng);
    let ts = table.shared().ts;
    thread::scope(|s| {
        for n in 0..4 {
            let (table, mine) = (&table, &mine);
            s.spawn(move || {
                let mut rng = Rng(102 + n);
                for back in [0, 5, 0] {
                    table.check(mine, ts - back, &mut rng).unwrap();
                }
            });
        }
    });
    let usage = mine.usage();
    assert!(usage.evicted > 8 && usage.pages <= 8, "{usage:?}");
}

/// Heads that cannot be read: what this instance wrote stays whole, and is right, and is asked for again
/// when the set has something new, not at each call.
#[test]
fn a_segment_stays_whole_if_its_head_is_lost() {
    let mut rng = Rng(106);
    let (table, mine) = filled(1, &mut rng);
    fill(&table, &mine, &mut rng);
    let (w, set) = (&table.world, table.set());
    let segment = set.get(KEY).unwrap().segments[1];
    let key = segment.at.pack.key();
    let right = w.store.peek(&key).unwrap();
    w.store.poke(&key, vec![0; right.len()].into());
    // With a cache that has nothing of it.
    let cache = cache(&w.time, &w.store, 1, 64 << 20);
    let follow = || block_on(&w.time, mine.index.follow(&cache, &*w.keys, &table.set()));
    assert!(follow().is_err());
    let gets = w.store.served(Op::Get);
    for _ in 0..3 {
        follow().unwrap();
    }
    assert_eq!(w.store.served(Op::Get), gets);
    let last = table.shared().ts;
    table.check(&mine, last, &mut rng).unwrap();

    w.store.poke(&key, right);
    let whole = mine.memory.used();
    let position = table.freeze(&[&mine]);
    assert!(table.fold(0, &mine, position, 0).unwrap());
    follow().unwrap();
    assert!(mine.memory.used() < whole);
    table.check(&mine, last, &mut rng).unwrap();
}

/// AC-33, AC-40: with no page to be had, everything but a search goes on, and asks for none.
#[test]
fn only_searches_read_pages() {
    let mut rng = Rng(95);
    let (table, _) = filled(3, &mut rng);
    let (w, set) = (&table.world, table.set());
    without_pages(&table);
    let cache = cache(&w.time, &w.store, 0, 64 << 20);
    let before = w.store.served(Op::Get);
    let mine = table.open_in(&cache, &set);
    let gets = w.store.served(Op::Get);
    assert_eq!(gets - before, 3);

    // Updates of the rows that the segments have, and of those before them.
    let last = table.shared().ts;
    let keys: Vec<u64> = table.shared().rows.keys().copied().collect();
    let (mut ts, mut updates) = (last, 0);
    for position in (set.position() + 1..).take(4) {
        while updates < 2_500 * (position - set.position()) {
            ts += 1;
            let row = |k: &u64| {
                let row = Row::random(&mut rng);
                (
                    *k,
                    Some(Row {
                        vector: None,
                        ..row
                    }),
                )
            };
            let rows: Vec<_> = keys.iter().map(row).collect();
            updates += rows.len() as u64;
            let rows = rows.iter().map(change).collect();
            mine.index.apply(ts, rows).unwrap();
            mine.index.search(ts, |_| Ok(())).unwrap();
        }
        mine.index.freeze(position).unwrap();
        mine.index.seal(position, 0).unwrap();
    }
    mine.index.segments(0).unwrap();
    let usage = mine.usage();
    assert_eq!((usage.fetched, usage.fetching), (0, 0));
    assert_eq!(w.store.served(Op::Get), gets);
    assert_eq!(mine.index.state(), Ok(()));
    assert!(table.check(&mine, last, &mut rng).is_err());
    mine.usage();
    let gets = w.store.served(Op::Get);
    // Nobody searches, so nobody asks again.
    thread::sleep(Duration::from_millis(50));
    assert_eq!(w.store.served(Op::Get), gets);
}

/// AC-39: once the set has what an instance sealed or merged, it has the head of that and no more, and reads
/// the rest from NVMe, where it went with the pack.
#[test]
fn what_was_written_here_is_read_by_page_too() {
    let mut rng = Rng(92);
    let (table, mine) = filled(2, &mut rng);
    let gets = || table.world.store.served(Op::Get);
    let ts = table.shared().ts;
    fill(&table, &mine, &mut rng);
    let whole = mine.memory.used();
    let stored = |n: usize| {
        let set = table.set();
        let region = set.get(KEY).unwrap().segments[n].at.region;
        (region.len + region.paged) as usize
    };
    table.follow(0, &mine).unwrap();
    assert!(whole - mine.memory.used() > stored(2) / 4);
    let last = table.shared().ts;
    let mut check = || {
        for ts in [ts, last] {
            table.check(&mine, ts, &mut rng).unwrap();
        }
    };
    check();

    let before = mine.memory.used();
    table.merge(0, &mine, 0..3, 0).unwrap();
    check();
    assert!(mine.memory.used() > before + stored(2) / 2);
    assert!(table.add_merged(0, &mine).unwrap());
    table.follow(0, &mine).unwrap();
    check();
    assert!(mine.memory.used() < before);
    assert_eq!(mine.index.segments(0).unwrap().len(), 1);
    assert!(mine.usage().fetched > 0);
    assert_eq!(gets(), 0);
}

/// AC-36: a revoke beside searches. Each is right or refused, and no page is left.
#[test]
fn a_revoke_ends_searches_by_page() {
    let mut rng = Rng(93);
    let (table, mine) = filled(2, &mut rng);
    let ts = table.shared().ts;
    let (revoked, right) = (AtomicBool::new(false), AtomicU64::new(0));
    thread::scope(|s| {
        for n in 0..3 {
            let (table, mine, revoked, right) = (&table, &mine, &revoked, &right);
            s.spawn(move || {
                let mut rng = Rng(94 + n);
                loop {
                    let after = revoked.load(Ordering::SeqCst);
                    match table.check(mine, ts, &mut rng) {
                        Ok(()) => assert!(!after),
                        Err(IndexError::Refused(Refused::Revoked)) => break,
                        Err(e) => panic!("{e:?}"),
                    }
                    right.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
        while right.load(Ordering::SeqCst) < 6 {
            thread::yield_now();
        }
        table.world.instances[0].cache.revoke(KEY.0);
        mine.index.revoke();
        revoked.store(true, Ordering::SeqCst);
    });
    let usage = mine.usage();
    assert_eq!((usage.pages, usage.pinned), (0, 0));
    assert_eq!(mine.index.state(), Err(Refused::Revoked));
}

/// AC-43: where the kernel refuses a `userfaultfd`, here for want of a descriptor, an index opens
/// whole, or not at all if its budget has no room for that. In a process of its own, as a
/// process asks the kernel once.
#[test]
fn an_index_opens_whole_without_userfaultfd() {
    const ALONE: &str = "PSCALE_SEARCH_WITHOUT_USERFAULTFD";
    if env::var_os(ALONE).is_none() {
        let mut child = Command::new("sh");
        child.args(["-c", r#"ulimit -n 256 && exec "$0" "$@""#]);
        child.arg(env::current_exe().unwrap()).arg("--exact");
        child.arg("paged::an_index_opens_whole_without_userfaultfd");
        let ran = child.env(ALONE, "1").output().unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        let passed = ran.status.success() && said.contains("1 passed");
        assert!(passed, "{said}{}", String::from_utf8_lossy(&ran.stderr));
        return;
    }
    let mut rng = Rng(110);
    let taken: Vec<_> = iter::from_fn(|| File::open("/dev/null").ok()).collect();
    assert!(taken.len() < 256);
    let table = Table::wide();
    let first = table.open(0, &table.set());
    drop(taken);
    for _ in 0..3 {
        fill(&table, &first, &mut rng);
        table.follow(0, &first).unwrap();
    }
    let (w, set) = (&table.world, table.set());
    assert!(set.get(KEY).unwrap().segments[0].at.region.paged > 0);
    let late = table.open(1, &set);
    let last = table.shared().ts;
    for mine in [&first, &late] {
        assert!(mine.pages.is_none());
        table.check(mine, last, &mut rng).unwrap();
        table.check(mine, last - 4, &mut rng).unwrap();
    }

    let cache = &w.instances[1].cache;
    let little = Room::new(cache, KEY.0, &Memory::new(late.memory.used() / 2));
    let files = Files::from(&little);
    let open = SearchIndex::open(cache, &*w.keys, &files, &table.definition, &set, KEY);
    let refused = block_on(&w.time, open).err();
    assert!(matches!(refused, Some(IndexError::Memory)), "{refused:?}");
}
