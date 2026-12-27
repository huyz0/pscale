//! What a leader whose files do not pass their check does to its group (AC-835).

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
#[path = "../../sst/tests/common/faulty.rs"]
mod memory;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use cell::{Cell, small};
use cluster::World;
use common::{begin, key};
use pscale_store::{Ended, Store, StoreError};
use pscale_txn::Isolation::ReadCommitted;

async fn put(w: &mut World, s: &Store, k: &str, v: &str) -> Result<Ended, StoreError> {
    let t = begin(s, ReadCommitted);
    t.write(&key(k), Some(v.as_bytes())).unwrap();
    w.until(t.commit()).await
}

async fn get(w: &mut World, s: &Store, k: &str) -> Option<String> {
    let t = begin(s, ReadCommitted);
    let view = t.view().unwrap();
    let text = |v: Option<&[u8]>| v.map(|v| String::from_utf8(v.to_vec()).unwrap());
    let r = w.until(t.read(view, &key(k), text)).await;
    r.unwrap()
}

fn seconds(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A node that writes files wrong hands its groups over, and the next leader writes what it could not.
#[test]
fn a_leader_whose_files_are_wrong_gives_way() {
    common::run(async {
        let mut w = World::new(4, 3, 1);
        let bad = Arc::new(AtomicU64::new(0));
        let is = bad.clone();
        let mut cell = Cell::default();
        cell.equip = Some(Arc::new(move |shared| {
            let (node, is) = (shared.node, is.clone());
            let flip = move |m: &memory::Moment<'_>| {
                (!m.opened && node == is.load(Relaxed)).then_some(m.plain.len() / 2 * 8)
            };
            let keys = shared.storage.keys.clone();
            shared.storage.keys = Arc::new(memory::Faulty::new(keys, flip));
        }));
        w.cell = Some(cell);
        w.settings = small();
        w.start_all();
        let id = w.elect(1);
        bad.store(id, Relaxed);
        let s = w.store(id, 1);
        for i in 0..40 {
            put(&mut w, &s, &format!("k{i}"), &"v".repeat(100))
                .await
                .unwrap();
        }
        for times in 1..=3 {
            assert!(s.serves(), "it led till then");
            let e = w.until(s.maintain()).await.unwrap_err();
            assert!(e.to_string().contains("not installed"), "{times}: {e}");
            w.run(seconds(5));
        }
        let next = w.elect(1);
        assert_ne!(next, id);
        let new = w.store(next, 1);
        put(&mut w, &new, "more", "1").await.unwrap();
        w.run(seconds(60));
        w.until(new.maintain()).await.unwrap();
        assert!(
            new.memory_bytes().unwrap() < 4_000,
            "most rows are in files"
        );
        for i in 0..40 {
            assert_eq!(
                get(&mut w, &new, &format!("k{i}")).await,
                Some("v".repeat(100))
            );
        }
        assert_eq!(w.serving(1), [next]);
    });
}
