//! What no caller sees: when a chunk is full, what it lets go, and which buffers are kept.

#[path = "../tests/common/files.rs"]
#[allow(dead_code)]
pub(crate) mod cell;
#[path = "../tests/common/mod.rs"]
pub(crate) mod common;
mod idle;

use std::collections::BTreeSet;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::time::Duration;

use bytes::Bytes;
use pscale_clock::Timestamp;
use pscale_crypto::Key;
use pscale_sim::{LogDisk, SimDisk};
use pscale_sst::KeyRange;
use pscale_sst::block::Key as RowKey;
use pscale_txlog::Ciphers;
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{Branch, Engine, Layout, TxnParts};

use crate::carry::Others;
use crate::chunk::{CHUNK_BYTES, CHUNK_ROWS, Chunk, PAGES};
use crate::disk::{SPARE_BYTES, SharedDisk, StagedDisk};
use crate::merge::{Merge, range};
use crate::store::Committing;
use crate::waiter::Waiter;
use crate::{BoxedAead, Keys, Settings, Store, StoreError};

#[test]
fn a_chunk_is_full_at_its_last_row_or_byte() {
    let mut c = Chunk::new();
    assert!(c.is_empty());
    for _ in 1..CHUNK_ROWS {
        assert!(c.push(b"k", b""));
    }
    assert!(!c.is_empty());
    assert!(!c.push(b"k", b""), "{CHUNK_ROWS} rows");
    c.clear();
    assert!(c.push(b"k", &vec![0; CHUNK_BYTES - 2]));
    c.clear();
    assert!(!c.push(b"k", &vec![0; CHUNK_BYTES - 1]));
}

/// But for the key to go on after, which is that of the last row of a full chunk.
#[test]
fn a_keyless_chunk_has_no_keys() {
    let page = Bytes::from(vec![7; 100]);
    let mut c = Chunk::new();
    c.keyless();
    c.expect(3);
    assert!(c.push(b"a", b"1"));
    assert!(c.push_from(RowKey::whole(b"b"), &page, 0..90));
    assert!(!c.push_from(RowKey::whole(b"c"), &page, 0..2));
    c.finish(true);
    let row = |i| c.row(i);
    assert_eq!(row(0), (&b""[..], &b"1"[..]));
    assert_eq!(row(1), (&b""[..], &page[..90]));
    assert_eq!(row(2), (&b"c"[..], &page[..2]));
    assert_eq!((c.last(), c.bytes()), (Some(&b"c"[..]), 1 + 90 + 2 + 1));
    c.clear();
    assert!(c.push(b"d", b"4"));
    c.finish(false);
    assert_eq!((c.row(0), c.last()), ((&b""[..], &b"4"[..]), None));
}

/// Few rows with more after them: others waited. Not so a short scan's, or a few large rows.
#[test]
fn a_chunk_broken_off_early_is_short() {
    let filled = |rows: usize, bytes: usize, more: bool| {
        let mut c = Chunk::new();
        (0..rows).for_each(|_| {
            c.push(b"k", &vec![0; bytes - 1]);
        });
        c.finish(more);
        c.is_short()
    };
    assert!(filled(32, 100, true));
    assert!(!filled(32, 100, false));
    assert!(!filled(CHUNK_ROWS / 4, 1, true) && filled(CHUNK_ROWS / 4 - 1, 1, true));
    assert!(!filled(4, CHUNK_BYTES / 16, true) && filled(4, CHUNK_BYTES / 16 - 1, true));
    assert!(!Chunk::new().is_short());
}

/// Long values stay in their pages until the scan rests; short ones and keys are copied at once.
#[test]
fn a_chunk_lends_long_values_and_lets_go_of_them() {
    let page = |b: u8| Bytes::from(vec![b; 400]);
    let (one, two) = (page(1), page(2));
    let mut c = Chunk::new();
    let rows = [
        (&one, 0..63),
        (&one, 64..128),
        (&two, 0..200),
        (&two, 200..400),
        (&one, 0..0),
    ];
    for (i, (page, at)) in rows.iter().enumerate() {
        assert!(c.push_from(RowKey::whole(&[i as u8, 7]), page, at.clone()));
    }
    let check = |c: &Chunk, lent: usize| {
        assert_eq!(c.len(), rows.len());
        for (i, (page, at)) in rows.iter().enumerate() {
            assert_eq!(c.row(i), (&[i as u8, 7][..], &page[at.clone()]));
        }
        let mut values = vec![];
        c.values(1..rows.len(), &mut values);
        assert!((1..rows.len()).all(|i| values[i - 1] == c.row(i).1));
        assert_eq!(values.len(), rows.len() - 1);
        assert_eq!(c.held(), 10 + 63 + lent);
    };
    // Both pages, whatever its rows take of them.
    check(&c, 800);
    assert!(!one.is_unique() && !two.is_unique());
    let mut wire = vec![];
    c.finish(true);
    c.put(&mut wire);
    c.rest();
    check(&c, 64 + 400);
    assert!(one.is_unique() && two.is_unique());
    assert!(c.more());
    // Another node's copy of it is the same, whether its values were lent or not.
    let mut again = vec![];
    c.put(&mut again);
    assert_eq!(wire, again);
    let mut there = Chunk::new();
    there.fill_with(&wire).unwrap();
    check(&there, 64 + 400);
    // A chunk filled again holds no page of the last.
    c.push_from(RowKey::whole(b"k"), &one, 0..100);
    c.clear();
    assert!(one.is_unique() && c.held() == 0);
}

#[test]
fn a_chunk_holds_no_more_than_a_few_pages() {
    let pages: Vec<_> = (0..PAGES + 2)
        .map(|i| Bytes::from(vec![i as u8; 100]))
        .collect();
    let mut c = Chunk::new();
    for p in &pages {
        assert!(c.push_from(RowKey::whole(b"k"), p, 0..100));
    }
    assert!((0..pages.len()).all(|i| c.row(i).1 == &pages[i][..]));
    assert_eq!(pages.iter().filter(|p| !p.is_unique()).count(), PAGES);
}

#[test]
fn a_chunk_is_full_by_the_bytes_it_was_lent() {
    let page = Bytes::from(vec![0; CHUNK_BYTES]);
    let mut c = Chunk::new();
    assert!(c.push_from(RowKey::whole(b"k"), &page, 0..CHUNK_BYTES - 2));
    c.clear();
    assert!(!c.push_from(RowKey::whole(b"k"), &page, 0..CHUNK_BYTES - 1));
}

#[test]
fn a_scan_that_rests_or_is_over_holds_no_files() {
    let merge = || {
        Some(Box::new(Merge::new(
            KeyRange::new(b"a", b"b"),
            Engine::newest(),
            false,
        )))
    };
    let mut c = Chunk::new();
    c.push(b"a", b"1");
    c.merge = merge();
    c.finish(true);
    assert!(c.merge.is_some() && c.more());
    c.rest();
    assert!(c.merge.is_none() && c.more());
    c.merge = merge();
    c.finish(false);
    assert!(c.merge.is_none() && !c.more());
}

/// Writes `bytes` through a flush, and returns the size of the buffer kept.
fn kept(disk: &mut StagedDisk, bytes: usize) -> usize {
    disk.write_at(1, 0, &vec![1; bytes]).unwrap();
    let mut flush = disk.take().unwrap();
    let r = disk.disk.flush(&mut flush);
    disk.done(flush, r);
    disk.sync(1).unwrap();
    disk.spare.data.len()
}

#[test]
fn a_flush_buffer_is_kept_unless_a_large_commit_grew_it() {
    let mut disk = SimDisk::default();
    disk.create(1).unwrap();
    let mut disk = StagedDisk::new(SharedDisk::new(Box::new(disk)));
    disk.stage(true);
    assert_eq!(SPARE_BYTES, 8 * 1024 * 1024);
    assert_eq!(kept(&mut disk, 4096), 4096);
    assert_eq!(kept(&mut disk, SPARE_BYTES), SPARE_BYTES);
    assert_eq!(kept(&mut disk, SPARE_BYTES + 4096), 0);
}

#[test]
fn a_range_ends_with_a_key_or_just_before_it() {
    let r = range(Excluded(b"a"), Included(b"b"));
    assert_eq!(
        (&r.start[..], r.end.as_deref()),
        (&b"a\0"[..], Some(&b"b\0"[..]))
    );
    let r = range(Included(b"a"), Excluded(b"b"));
    assert_eq!(
        (&r.start[..], r.end.as_deref()),
        (&b"a"[..], Some(&b"b"[..]))
    );
    let r = range(Unbounded, Unbounded);
    assert_eq!((&r.start[..], r.end.as_deref()), (&b""[..], None));
}

/// Keys of which database 5's is revoked.
struct OneRevoked;

impl Ciphers for OneRevoked {
    type Aead = BoxedAead;
    fn dek(&self, _: u64) -> Option<Key> {
        None
    }
    fn revoked(&self, db: u64) -> bool {
        db == 5
    }
    fn aead(&mut self, _: &Key) -> BoxedAead {
        unreachable!("no key")
    }
}

#[test]
fn a_revoked_key_is_told_from_an_unknown_one() {
    let keys = Keys::new(OneRevoked);
    assert!(keys.revoked(5) && !keys.revoked(6));
}

#[test]
fn a_log_without_its_key_does_not_open() {
    common::run(async {
        let disk = common::Disk::default();
        let s = common::open(&disk);
        let t = common::begin(&s, ReadCommitted);
        t.write(&common::key("a"), Some(b"1")).unwrap();
        t.commit().await.unwrap();
        drop((t, s));
        let clock = common::Steps::default();
        let e = Store::open(disk, Keys::new(OneRevoked), clock, Settings::default());
        let e = format!("{:?}", e.err().unwrap());
        assert!(e.contains("does not replay: NoKey(7)"), "{e}");
    });
}

#[test]
fn who_asks_a_stopped_store_for_a_commit_does_not_wait() {
    let s = common::open(&common::Disk::default());
    assert!(matches!(s.outcome(&Waiter::default()), Committing::Wait));
    s.lock().stop();
    let r = s.outcome(&Waiter::default());
    assert!(matches!(r, Committing::Done(Err(StoreError::Unknown))));
}

/// A session that was asked for the next flush and then learns that its own commit is done asks the
/// next one, who would wait for ever.
#[test]
fn who_need_not_write_the_next_flush_hands_it_on() {
    common::run(async {
        let s = common::open(&common::Disk::default());
        let t = common::begin(&s, ReadCommitted);
        t.write(&common::key("a"), Some(b"1")).unwrap();
        s.lock().flushing = true;
        let mut commit = std::pin::pin!(t.commit());
        let short = Duration::from_millis(20);
        let waits = tokio::time::timeout(short, &mut commit).await;
        assert!(waits.is_err(), "another flushes");
        s.lock().flushing = false;
        let other = Waiter::default();
        other.tell(Ok(()));
        assert!(matches!(s.outcome(&other), Committing::Done(Ok(_))));
        let waits = tokio::time::timeout(short, &mut commit).await;
        assert!(waits.is_err(), "nobody was asked");
        let other = Waiter::default();
        other.hand_over();
        other.tell(Ok(()));
        assert!(matches!(s.outcome(&other), Committing::Done(Ok(_))));
        let done = tokio::time::timeout(Duration::from_secs(10), commit).await;
        assert!(done.expect("it was asked").is_ok());
    });
}

/// Only while a flush that should be short is under way does nobody hear when a commit may be shown: its
/// writer looks then. What waited for the clocks and does no more wakes nobody.
#[test]
fn a_long_flush_keeps_no_commit_from_being_shown() {
    common::run(async {
        let settings = Settings {
            clock_error: Some(Duration::from_secs(1)),
            ..Settings::default()
        };
        let disk = common::Disk::default();
        let s = common::open_with(&disk, settings);
        let (tell, told) = std::sync::mpsc::channel();
        let during = s.clone();
        let hears = move || {
            let g = &mut *during.lock();
            g.shows = Some(Timestamp::from_u64(1 << 20));
            let hears = during.all.note_due(g);
            assert_eq!(g.shows.take().is_some(), !hears);
            tell.send(hears).unwrap();
        };
        disk.0.lock().unwrap().during_sync = Some(Box::new(hears));
        for (bytes, quick) in [(1, true), (1, false), (100_000, true), (100_000, false)] {
            let t = common::begin(&s, ReadCommitted);
            t.write(&common::key("a"), Some(&vec![0; bytes])).unwrap();
            s.show();
            s.lock().quick = quick;
            t.commit().await.unwrap();
            let first = told.try_recv().unwrap();
            assert_eq!(first, bytes > 1 || !quick, "{bytes} {quick}");
            told.try_iter().for_each(drop);
        }
        let g = &mut *s.lock();
        g.shows = Some(Timestamp::from_u64(1 << 20));
        g.call(|_, _| ());
        assert_eq!(g.shows, None);
    });
}

/// Another can be in doubt by the time a commit has waited for the last one that was. So the hold of the
/// lock that would commit looks again, and does nothing then; it once refused the commit.
#[test]
fn a_commit_that_meets_one_in_doubt_does_nothing_yet() {
    common::run(async {
        let s = common::open(&common::Disk::default());
        let [a, b] = [1, 2].map(|_| common::begin(&s, ReadCommitted));
        for t in [&a, &b] {
            t.write(&common::key("version"), Some(b"1")).unwrap();
        }
        let branch = Branch {
            group: 1,
            term: 1,
            id: 1,
        };
        let parts = TxnParts {
            branch,
            decider: branch,
            others: vec![],
        };
        let prepared = s.with(|e| e.prepare(a.id(), parts, |_| ())).unwrap();
        assert!(prepared.unwrap().is_some());
        let mut others = Some(Others {
            db: 9,
            parts: vec![],
            held: vec![],
        });
        let r = s.commit(b.id(), &b.waiter, &mut others);
        assert!(matches!(r, Ok(None)));
        assert!(others.is_some() && b.is_open());
        assert!(s.with(|e| e.abort_committing(a.id())).unwrap());
        assert_eq!(b.commit().await, Ok(crate::Ended::Committed));
    });
}

#[test]
fn a_fold_leaves_nobody_waiting_behind() {
    common::run(async {
        let mut cell = cell::Cell::default();
        let s = cell.open(cell::small());
        let t = common::begin(&s, ReadCommitted);
        t.write(&common::key("a"), Some(b"1")).unwrap();
        t.commit().await.unwrap();
        drop(t);
        cell.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
        assert!(cell.served()[1] > 0, "it folded");
        let g = s.lock();
        assert_eq!(
            (g.groups[0].sessions.len(), g.groups[0].committing.len()),
            (0, 0)
        );
    });
}

#[test]
fn a_scan_beside_someone_who_waits_reads_a_few_rows_at_a_time() {
    let s = common::open(&common::Disk::default());
    common::run(async {
        let t = common::begin(&s, ReadCommitted);
        for i in 0..100 {
            t.write(&common::key(&format!("{i:03}")), Some(b"v"))
                .unwrap();
        }
        t.commit().await.unwrap();
        let t = common::begin(&s, ReadCommitted);
        let view = t.view().unwrap();
        let mut sizes = Vec::new();
        for (asked, keyless) in [(true, false), (true, true), (false, false)] {
            if asked {
                s.all.asking.raise();
            }
            let (from, to) = (common::key(""), common::key("~"));
            let mut c = Chunk::new();
            if keyless {
                c.keyless();
            }
            let mut rows = 0;
            loop {
                t.scan(view, Included(&from), Excluded(&to), &mut c)
                    .await
                    .unwrap();
                sizes.push(c.len());
                rows += c.len();
                if !c.more() {
                    break;
                }
            }
            assert_eq!(rows, 100);
            if asked {
                s.all.asking.lower();
            }
        }
        assert_eq!(sizes, [32, 32, 32, 4, 32, 32, 32, 4, 100]);
    });
}

#[test]
fn a_scan_is_cut_the_same_beside_someone_who_waits() {
    let s = common::open(&common::Disk::default());
    common::run(async {
        for part in 0..12 {
            let t = common::begin(&s, ReadCommitted);
            for i in 0..crate::PART_KEYS / 4 {
                t.write(&common::key(&format!("{part:02}{i:05}")), Some(b"v"))
                    .unwrap();
            }
            t.commit().await.unwrap();
        }
        let t = common::begin(&s, ReadCommitted);
        let (from, to) = (common::key(""), common::key("~"));
        let cuts = async || t.cuts(Included(&from), Excluded(&to)).await;
        let alone = cuts().await;
        assert!(alone.len() >= 2);
        s.all.asking.raise();
        assert_eq!(cuts().await, alone);
        s.all.asking.lower();
    });
}

/// AC-485: the bucket whose fold frees the most comes first, then the one with the most new files, each
/// once a round, and none that another works on.
#[test]
fn the_bucket_that_needs_it_most_comes_first() {
    common::run(async {
        let mut cell = cell::Cell::default();
        cell.layout = Layout::new([(0, 1), (8, 2), (16, 3)]);
        cell.fold = pscale_fold::Settings::default();
        let s = cell.open(cell::small());
        let put = async |db: u64, bytes: usize| {
            let t = common::begin(&s, ReadCommitted);
            t.write(
                &[db.to_be_bytes(), *b"some key"].concat(),
                Some(&vec![1; bytes]),
            )
            .unwrap();
            t.commit().await.unwrap();
        };
        let turns = |had: &mut BTreeSet<u64>| {
            let turns: Vec<_> = std::iter::from_fn(|| s.next_turn(had)).collect();
            turns.iter().map(|t| t.bucket).collect::<Vec<_>>()
        };
        for (db, bytes) in [(1, 3_000), (9, 9_000), (17, 5_000)] {
            put(db, bytes).await;
        }
        assert_eq!(turns(&mut BTreeSet::new()), [2, 3, 1]);
        let first = s.next_turn(&mut BTreeSet::new());
        assert_eq!(turns(&mut BTreeSet::new()), [3, 1], "one is taken");
        drop(first);
        assert_eq!(turns(&mut BTreeSet::from([3])), [2, 1]);
        s.maintain().await.unwrap();
        // Now the first two have one file more than the last.
        for db in [1, 9] {
            put(db, 3_000).await;
        }
        s.maintain().await.unwrap();
        for db in [17, 9] {
            put(db, 3_000).await;
        }
        assert_eq!(turns(&mut BTreeSet::new()), [2, 3]);
    });
}
