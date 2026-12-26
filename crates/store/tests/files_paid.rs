//! A store that is only read merges its files once reads paid for it, and asks for nothing before (AC-610).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::time::Duration;

use cell::Cell;
use common::{begin, key, run};
use pscale_blob::Op;
use pscale_fold::compact::Prices;
use pscale_store::{Settings, Store};
use pscale_txn::Isolation::ReadCommitted;

fn row(i: u32) -> Vec<u8> {
    key(&format!("{i:05}"))
}

/// Reads rows that only the oldest file has, `n` times.
async fn look(s: &Store, n: u32) {
    let t = begin(s, ReadCommitted);
    let view = t.view().unwrap();
    for i in 0..n {
        let found = t.read(view, &row(2 + i % 90), |v| v.is_some()).await;
        assert!(found.unwrap());
    }
}

#[test]
fn a_store_that_is_only_read_merges_once_that_is_paid_for() {
    run(async {
        for restarted in [false, true] {
            let mut cell = Cell::default();
            cell.fold = pscale_fold::Settings::default();
            cell.fold.policy.l0_ratio_pct = 1_000_000;
            cell.fold.policy.l0_merge_files = 9;
            // Two PUTs for 200 µs of a core.
            cell.fold.dead.prices = Prices {
                put: 100,
                get: 0,
                gb_day: 0,
                merge_gib: 0,
            };
            let mut s = cell.open(Settings::default());
            for rows in [100, 1, 1, 1] {
                let t = begin(&s, ReadCommitted);
                for i in 0..rows {
                    t.write(&row(i), Some(b"a row")).unwrap();
                    t.write(&row(99 - i), Some(b"a row")).unwrap();
                }
                t.commit().await.unwrap();
                cell.clock.jump(Duration::from_secs(16 * 60));
                s.maintain().await.unwrap();
            }
            if restarted {
                drop(s);
                s = cell.open(Settings::default());
            }
            let puts = cell.objects.served(Op::Put);
            // Three looks too many each, at 160 ns.
            look(&s, 200).await;
            let before = cell.served();
            s.maintain().await.unwrap();
            assert_eq!(cell.served(), before, "too early");
            look(&s, 400).await;
            s.maintain().await.unwrap();
            assert_eq!(cell.objects.served(Op::Put), puts + 2);
            // One file is left.
            look(&s, 1_000).await;
            s.maintain().await.unwrap();
            assert_eq!(cell.objects.served(Op::Put), puts + 2);
            assert_eq!(cell.objects.served(Op::List), 0);
        }
    });
}
