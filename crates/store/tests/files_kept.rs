//! How long files stay: what a store that rests deletes, and what a scan keeps from it.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::future::poll_fn;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::pin::pin;
use std::time::Duration;

use cell::{Cell, small};
use common::{begin, key, run};
use pscale_blob::{Faults, Op, Transport};
use pscale_store::{Chunk, Settings, Store};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use pscale_txn::Layout;

const MINUTE: Duration = Duration::from_secs(60);

fn row(i: u32) -> Vec<u8> {
    key(&format!("{i:05}"))
}

/// Writes `rows` rows with `v`, and folds and merges them into files.
async fn put(c: &Cell, s: &Store, rows: u32, v: u8) {
    let t = begin(s, ReadCommitted);
    for i in 0..rows {
        t.write(&row(i), Some(&[v; 8])).unwrap();
    }
    t.commit().await.unwrap();
    c.clock.jump(16 * MINUTE);
    s.maintain().await.unwrap();
}

async fn ssts(c: &Cell) -> usize {
    let page = c.objects.list("", None).await.unwrap();
    let keys = page.keys.iter();
    keys.filter(|k| k.as_str().contains("/sst/")).count()
}

#[test]
fn a_store_at_rest_deletes_what_its_own_merges_replaced_and_asks_once() {
    run(async {
        let mut cell = Cell::default();
        // Nothing is ever written to the other bucket.
        cell.layout = Layout::new([(0, 1), (8, 2)]);
        let s = cell.open(small());
        put(&cell, &s, 3, 1).await;
        put(&cell, &s, 3, 2).await;
        let before = cell.served();
        assert_eq!(before[2], 0);
        for _ in 0..5 {
            cell.clock.jump(10 * MINUTE);
            s.maintain().await.unwrap();
        }
        assert_eq!(cell.served(), before, "within the hour");
        cell.clock.jump(11 * MINUTE);
        s.maintain().await.unwrap();
        let after = cell.served();
        assert!(after[2] >= 2, "{after:?}");
        assert_eq!(after[..2], before[..2]);
        for _ in 0..9 {
            cell.clock.jump(10 * MINUTE);
            s.maintain().await.unwrap();
        }
        assert_eq!(cell.served(), after);
        assert_eq!(cell.objects.served(Op::List), 0);
    });
}

#[test]
fn a_failed_round_is_repeated_when_its_wait_is_over_and_no_sooner() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        let down = |on| Faults {
            server_error: f64::from(u8::from(on)),
            ..Faults::NONE
        };
        cell.objects.set_faults(down(true));
        let t = begin(&s, ReadCommitted);
        t.write(&row(0), Some(&[1; 2_000])).unwrap();
        t.commit().await.unwrap();
        s.maintain().await.unwrap_err();
        cell.objects.set_faults(down(false));
        cell.clock.jump(Duration::from_millis(999));
        s.maintain().await.unwrap();
        assert!(s.memory_bytes().unwrap() > 2_000);
        cell.clock.jump(Duration::from_millis(1));
        s.maintain().await.unwrap();
        assert!(s.memory_bytes().unwrap() < 1_000);
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scan {
    Never,
    Halfway,
    Rested,
    Over,
}

/// How many SSTs are left, once all that were replaced are due, beside a scan that began before.
async fn left_beside(scan: Scan) -> usize {
    const ROWS: u32 = 3_000;
    let mut cell = Cell::default();
    let s = cell.open(Settings::default());
    put(&cell, &s, ROWS, 1).await;
    let t = begin(&s, RepeatableRead);
    let v = t.view().unwrap();
    let mut chunk = Chunk::new();
    let mut seen = 0;
    let mut more = scan != Scan::Never;
    while more {
        t.scan(v, Unbounded, Unbounded, &mut chunk).await.unwrap();
        seen += chunk.len();
        assert!(chunk.more() || seen == ROWS as usize);
        more = scan == Scan::Over && chunk.more();
    }
    if scan == Scan::Rested {
        chunk.rest();
    }
    put(&cell, &s, ROWS, 2).await;
    for _ in 0..3 {
        cell.clock.jump(61 * MINUTE);
        s.maintain().await.unwrap();
    }
    let left = ssts(&cell).await;
    // It goes on where it was all the same.
    while scan != Scan::Never && chunk.more() {
        t.scan(v, Unbounded, Unbounded, &mut chunk).await.unwrap();
        seen += chunk.len();
        assert!((0..chunk.len()).all(|i| chunk.row(i).1 == [1; 8]));
    }
    assert!(scan == Scan::Never || seen == ROWS as usize);
    left
}

#[test]
fn a_scan_keeps_its_files_until_it_rests_or_ends() {
    run(async {
        let free = left_beside(Scan::Never).await;
        assert!(left_beside(Scan::Halfway).await > free);
        assert_eq!(left_beside(Scan::Rested).await, free);
        assert_eq!(left_beside(Scan::Over).await, free);
    });
}

/// The scan of a cold table, a chunk at a time with a pause after each, asks the object store for
/// what one without pauses does.
#[test]
fn a_scan_paused_between_chunks_makes_no_other_request() {
    const ROWS: u32 = 20_000;
    run(async {
        let mut cell = Cell::default();
        // Room for what a pause gives back.
        cell.cache_bytes = 16 << 20;
        let s = cell.open(Settings::default());
        put(&cell, &s, ROWS, 1).await;
        drop(s);
        let mut gets = vec![];
        for pauses in [false, true] {
            // A new process, whose cache is empty.
            let s = cell.open(Settings::default());
            let t = begin(&s, ReadCommitted);
            let v = t.view().unwrap();
            let (mut chunk, mut seen) = (Chunk::new(), 0);
            let before = cell.served()[0];
            loop {
                let scan = t.scan(v, Unbounded, Unbounded, &mut chunk);
                scan.await.unwrap();
                seen += chunk.len();
                if pauses {
                    chunk.pause();
                }
                if !chunk.more() {
                    break;
                }
            }
            assert_eq!(seen, ROWS as usize);
            gets.push(cell.served()[0] - before);
        }
        assert!(gets[0] > 20, "{gets:?}");
        assert_eq!(gets[0], gets[1]);
    });
}

#[test]
fn a_scan_of_files_begins_and_ends_where_its_bounds_say() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        put(&cell, &s, 40, 1).await;
        assert_eq!(s.memory_bytes().unwrap(), 0);
        let t = begin(&s, ReadCommitted);
        let v = t.view().unwrap();
        for (from, to) in [(3, 3), (3, 4), (3, 20), (0, 39)] {
            let (a, b) = (row(from), row(to));
            let ends = [
                (Included(&a[..]), Included(&b[..]), from..to + 1),
                (Included(&a), Excluded(&b), from..to),
                (Excluded(&a), Included(&b), from + 1..to + 1),
            ];
            for (start, end, want) in ends {
                let mut chunk = Chunk::new();
                t.scan(v, start, end, &mut chunk).await.unwrap();
                let got: Vec<_> = (0..chunk.len()).map(|i| chunk.row(i).0.to_vec()).collect();
                let want: Vec<_> = want.map(row).collect();
                assert_eq!(got, want, "{start:?} {end:?}");
            }
        }
    });
}

#[test]
fn what_an_earlier_process_left_to_delete_goes_though_the_bucket_is_idle() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        for v in [1, 2] {
            put(&cell, &s, 1, v).await;
        }
        assert_eq!(cell.served()[2], 0);
        drop(s);
        let s = cell.open(small());
        s.maintain().await.unwrap();
        let before = cell.served();
        cell.clock.jump(59 * MINUTE);
        s.maintain().await.unwrap();
        assert_eq!(cell.served(), before);
        cell.clock.jump(2 * MINUTE);
        s.maintain().await.unwrap();
        let after = cell.served();
        assert_eq!((after[0], after[1]), (before[0] + 1, before[1]));
        // The two merged, and the ids a compaction claimed that it may have written.
        assert!(after[2] >= 2);
        for _ in 0..3 {
            cell.clock.jump(16 * MINUTE);
            s.maintain().await.unwrap();
        }
        assert_eq!(cell.served(), after);
    });
}

/// What is in memory is read without a wait, so whoever is to stop a scan could not before it has a row.
#[test]
fn a_scan_over_many_deleted_rows_lets_others_look() {
    run(async {
        let mut cell = Cell::default();
        // Else the second scan goes around them.
        let mut settings = small();
        settings.txn.dead_rows_noted = 0;
        let s = cell.open(settings);
        const ROWS: u32 = 4000;
        let polls = async || {
            let t = begin(&s, ReadCommitted);
            let mut chunk = Chunk::new();
            let view = t.view().unwrap();
            let mut polls = 0;
            {
                let mut scan = pin!(t.scan(view, Unbounded, Unbounded, &mut chunk));
                let done = poll_fn(|cx| {
                    polls += 1;
                    scan.as_mut().poll(cx)
                });
                done.await.unwrap();
            }
            (polls, chunk.row(0).0.to_vec())
        };
        for gone in [false, true] {
            let t = begin(&s, ReadCommitted);
            for i in 0..ROWS {
                let kept = !gone || i == ROWS - 1;
                t.write(&row(i), kept.then_some(&[7; 1000])).unwrap();
            }
            t.commit().await.unwrap();
            if !gone {
                cell.clock.jump(16 * MINUTE);
                s.maintain().await.unwrap();
            }
            // The first loads the pages.
            polls().await;
            let (polls, first) = polls().await;
            assert_eq!(first, row(if gone { ROWS - 1 } else { 0 }));
            assert!(if gone { polls > 10 } else { polls == 1 }, "{polls}");
        }
    });
}

/// AC-478: rows deleted by the last writer a store ever had leave the object store within the week:
/// also if a snapshot was open meanwhile, and if the store started anew, while the log still tells of
/// the bucket. Until then nothing is asked for them.
#[test]
fn deleted_rows_leave_a_store_nobody_writes_to() {
    for restarted in [false, true] {
        run(async {
            let mut cell = Cell::default();
            cell.fold = pscale_fold::Settings::default();
            let mut s = cell.open(small());
            put(&cell, &s, 500, 1).await;
            let read = begin(&s, RepeatableRead);
            let view = read.view().unwrap();
            let t = begin(&s, ReadCommitted);
            (0..500).for_each(|i| t.write(&row(i), None).unwrap());
            t.commit().await.unwrap();
            cell.clock.jump(16 * MINUTE);
            s.maintain().await.unwrap();
            assert_eq!(ssts(&cell).await, 2);
            let clock = cell.clock.clone();
            let hours = async |s: &Store, n: u32| {
                for _ in 0..n {
                    clock.jump(60 * MINUTE);
                    s.maintain().await.unwrap();
                }
            };
            hours(&s, 10 * 24).await;
            let seen = read.read(view, &row(7), |v| v.map(<[u8]>::to_vec)).await;
            assert_eq!(seen.unwrap(), Some(vec![1; 8]));
            assert_eq!(ssts(&cell).await, 2, "an open snapshot reads them");
            drop(read);
            if restarted {
                drop(s);
                s = cell.open(small());
            }
            hours(&s, 3).await;
            assert_eq!(ssts(&cell).await, 0, "restarted: {restarted}");
            let before = cell.served();
            hours(&s, 10 * 24).await;
            assert_eq!(cell.served(), before);
        });
    }
}
