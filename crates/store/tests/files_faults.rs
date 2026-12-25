//! The files behind a store when the object store fails or is slow, or a caller gives up
//! halfway.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use cell::{Cell, small};
use common::{begin, key, run};
use pscale_blob::Faults;
use pscale_bucket::store::manifest_key;
use pscale_sim::Entropy;
use pscale_store::{Chunk, Store, StoreError, Txn};
use pscale_txn::{Insert, Isolation, Layout};

use Isolation::{ReadCommitted, RepeatableRead};

async fn put(s: &Store, k: &[u8], v: &[u8]) -> Result<(), StoreError> {
    let t = begin(s, ReadCommitted);
    t.write(k, Some(v))?;
    t.commit().await.map(|_| ())
}

async fn newest(s: &Store, k: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
    let t = begin(s, ReadCommitted);
    t.read_latest(k, |v| v.map(<[u8]>::to_vec)).await
}

/// Every row of the test's database at `t`'s snapshot.
async fn all(t: &Txn, chunk: &mut Chunk) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (view, mut rows) = (t.view().unwrap(), Vec::new());
    loop {
        t.scan(view, Included(&key("")), Excluded(&key("~")), chunk)
            .await
            .unwrap();
        rows.extend((0..chunk.len()).map(|i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec())));
        if !chunk.more() {
            return rows;
        }
    }
}

#[test]
fn a_failing_object_store_is_asked_ever_less_and_memory_serves_on() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        put(&s, &key("a"), b"1").await.unwrap();
        cell.clock.jump(Duration::from_secs(16 * 60));
        s.maintain().await.unwrap();
        put(&s, &key("b"), &[2; 2_000]).await.unwrap();
        cell.objects.set_faults(Faults {
            server_error: 1.0,
            ..Faults::NONE
        });
        let mut failed = Vec::new();
        for second in 0..200 {
            if s.maintain().await.is_err() {
                failed.push(second);
            }
            cell.clock.jump(Duration::from_secs(1));
        }
        assert!((7..=10).contains(&failed.len()), "tried at {failed:?}");
        let waits: Vec<i32> = failed.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(waits.is_sorted() && waits.last() <= Some(&61), "{waits:?}");
        assert_eq!(newest(&s, &key("b")).await.unwrap().unwrap(), [2; 2_000]);
        let e = newest(&s, &key("a")).await.unwrap_err();
        assert_eq!(e.sqlstate(), "58030");
        assert!(e.to_string().contains("the object store failed"), "{e}");
        cell.objects.set_faults(Faults::NONE);
        cell.clock.jump(Duration::from_secs(61));
        s.maintain().await.unwrap();
        assert!(s.memory_bytes().unwrap() < 1_000, "folded at last");
        assert_eq!(newest(&s, &key("a")).await.unwrap().unwrap(), b"1");
        assert_eq!(newest(&s, &key("b")).await.unwrap().unwrap(), [2; 2_000]);
    });
}

#[test]
fn a_bucket_with_a_damaged_manifest_stops_no_other() {
    run(async {
        let mut cell = Cell::default();
        cell.layout = Layout::new([(0, 1), (8, 2)]);
        let junk = bytes::Bytes::from_static(b"not a manifest");
        cell.objects.poke(&manifest_key(1), junk);
        let s = cell.open(small());
        let other = [&8u64.to_be_bytes()[..], b"a"].concat();
        put(&s, &key("a"), &[1; 2_000]).await.unwrap();
        put(&s, &other, &[2; 3_000]).await.unwrap();
        s.maintain().await.unwrap_err();
        let left = s.memory_bytes().unwrap();
        assert!(
            (2_000..3_000).contains(&left),
            "{left} bytes: only one folded"
        );
        assert_eq!(newest(&s, &other).await.unwrap().unwrap(), [2; 3_000]);
        let e = newest(&s, &key("b")).await.unwrap_err();
        assert!(e.to_string().contains("damaged"), "{e}");
    });
}

/// Reads, scans, inserts and rounds of work are dropped wherever they wait; what is asked next
/// is answered as if they had never begun.
#[test]
fn what_is_given_up_halfway_leaves_nothing_behind() {
    run(async {
        let mut rng = Entropy::new(5);
        let mut cell = Cell::default();
        // Merges given up count as failed, and none is tried again while the clock stands: commits are not to
        // wait for them here.
        cell.fold.policy.l0_files_max = 1_000;
        let s = cell.open(small());
        cell.objects.set_faults(Faults {
            latency: Duration::from_millis(1),
            ..Faults::NONE
        });
        let mut want = std::collections::BTreeMap::new();
        let mut given_up = 0;
        for i in 0..400u32 {
            let k = key(&format!("{:03}", rng.below(100)));
            let v = vec![i as u8; 60];
            let patience = Duration::from_micros(rng.below(6_000));
            let t = begin(&s, RepeatableRead);
            let view = t.view().unwrap();
            let dropped = match rng.below(4) {
                0 => {
                    let r = t.read(view, &k, |v| v.map(<[u8]>::to_vec));
                    tokio::time::timeout(patience, r).await.is_err()
                }
                1 => {
                    let mut chunk = Chunk::new();
                    let r = tokio::time::timeout(patience, all(&t, &mut chunk));
                    r.await.is_err()
                }
                2 => tokio::time::timeout(patience, t.insert_unique(&k, &v))
                    .await
                    .is_err(),
                _ => tokio::time::timeout(patience, s.maintain()).await.is_err(),
            };
            given_up += u32::from(dropped);
            // The same transaction goes on.
            let was = want.get(&k);
            let got = t.read(view, &k, |v| v.map(<[u8]>::to_vec)).await.unwrap();
            assert_eq!(got.as_ref(), was, "{i}");
            t.rollback();
            let t = begin(&s, ReadCommitted);
            let did = t.insert_unique(&k, &v).await.unwrap();
            assert_eq!(did == Insert::Exists, want.contains_key(&k));
            if did == Insert::Exists {
                t.write(&k, Some(&v)).unwrap();
            }
            t.commit().await.unwrap();
            want.insert(k, v);
        }
        assert!(given_up > 50, "only {given_up}");
        s.maintain().await.unwrap();
        let t = begin(&s, RepeatableRead);
        let rows = all(&t, &mut Chunk::new()).await;
        assert!(rows == want.into_iter().collect::<Vec<_>>());
    });
}

/// A fold that one process logged and could not write, and the next wrote and could not log: the
/// one after knows the files for the group's own by the terms its log went through.
#[test]
fn a_fold_that_a_later_term_began_again_is_known_by_the_log() {
    run(async {
        for writes in 0..6 {
            let mut cell = Cell::default();
            let mut rng = Entropy::new(writes);
            let s = cell.open(small());
            // One whole fold, so that the next begins without a look at the files.
            put(&s, &key("a"), &[0; 2_000]).await.unwrap();
            s.maintain().await.unwrap();
            put(&s, &key("a"), &[1; 2_000]).await.unwrap();
            cell.objects.set_faults(Faults {
                server_error: 1.0,
                ..Faults::NONE
            });
            s.maintain().await.unwrap_err();
            cell.objects.set_faults(Faults::NONE);
            cell.disk.crash(&mut rng);
            let s = cell.open(small());
            {
                let mut d = cell.disk.0.lock().unwrap();
                d.dies_after = Some(d.ops + writes);
            }
            let _ = s.maintain().await;
            cell.disk.crash(&mut rng);
            let s = cell.open(small());
            let r = s.maintain().await;
            assert!(r.is_ok(), "{writes}: {r:?}");
            let got = newest(&s, &key("a")).await.unwrap();
            assert_eq!(got.unwrap(), [1; 2_000], "{writes}");
        }
    });
}

/// The record of its last fold went with the log, which other buckets let go of since.
#[test]
fn a_bucket_folded_before_the_log_begins_goes_on() {
    run(async {
        let mut cell = Cell::default();
        cell.layout = Layout::new([(0, 1), (8, 2)]);
        let other = [&8u64.to_be_bytes()[..], b"a"].concat();
        let s = cell.open(small());
        put(&s, &other, &[1; 2_000]).await.unwrap();
        s.maintain().await.unwrap();
        for i in 0..5 {
            put(&s, &key("a"), &[i; 2_000]).await.unwrap();
            s.maintain().await.unwrap();
        }
        drop(s);
        let s = cell.open(small());
        put(&s, &other, &[2; 2_000]).await.unwrap();
        s.maintain().await.unwrap();
        assert!(s.memory_bytes().unwrap() < 1_000);
        assert_eq!(newest(&s, &other).await.unwrap().unwrap(), [2; 2_000]);
    });
}
