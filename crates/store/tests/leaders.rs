//! What a change of leader does to sessions, to files and to a group that lost its quorum.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;

use std::task::{Context, Waker};
use std::time::Duration;

use bytes::Bytes;
use cell::{Cell, small};
use cluster::World;
use common::{Pinned, begin, key, poll};
use pscale_blob::Op;
use pscale_crypto::MacKey;
use pscale_store::{Ended, Store, StoreError, Txn};
use pscale_txlog::{ConfigClient, config};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{LockMode, TxnError};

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

/// The leader's store, once there is one.
fn leader(w: &mut World, group: u64) -> Store {
    let id = w.elect(group);
    w.store(id, group)
}

fn seconds(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A transaction that waits for `k`.
fn waiter(s: &Store, k: &'static str) -> Pinned<Result<Txn, StoreError>> {
    let t = begin(s, ReadCommitted);
    Box::pin(async move {
        t.lock_object(&key(k), LockMode::Update).await?;
        Ok(t)
    })
}

#[test]
fn who_waits_for_a_lock_learns_that_the_leader_is_gone() {
    common::run(async {
        let mut w = World::new(1, 3, 1);
        w.start_all();
        let id = w.elect(1);
        let s = w.store(id, 1);
        let mut first = waiter(&s, "a");
        let first = poll(&mut first).unwrap().unwrap();
        let mut second = waiter(&s, "a");
        assert!(poll(&mut second).is_none());
        w.net.lock().unwrap().alone.insert(id);
        w.run(seconds(2));
        assert!(matches!(
            poll(&mut second),
            Some(Err(StoreError::NotServing))
        ));
        assert_eq!(first.view().unwrap_err(), StoreError::NotServing);
        // The next leader knows nothing of it; the old one, back again, says who that is.
        let next = w.elect(1);
        assert_ne!(next, id);
        let new = w.store(next, 1);
        put(&mut w, &new, "a", "1").await.unwrap();
        w.net.lock().unwrap().alone.clear();
        w.run(seconds(1));
        assert_eq!(s.leader(), Some(next));
        assert!(!s.serves());
    });
}

/// A leader that nobody answers for a second does not serve, but may still lead when they are back.
#[test]
fn a_leader_that_did_not_serve_for_a_moment_kept_no_lock_of_who_left() {
    common::run(async {
        let mut w = World::new(1, 3, 1);
        w.start_all();
        let id = w.elect(1);
        let s = w.store(id, 1);
        let mut left = waiter(&s, "a");
        let left = poll(&mut left).unwrap().unwrap();
        let stays = begin(&s, ReadCommitted);
        let a = key("a");
        let mut waits = Box::pin(stays.lock_object(&a, LockMode::Update));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(waits.as_mut().poll(&mut cx).is_pending());
        // What it reads is kept for it, until it leaves.
        let before = begin(&s, ReadCommitted);
        let pin = before.pin(before.view().unwrap()).unwrap();
        w.net.lock().unwrap().alone.insert(id);
        while s.serves() {
            w.step();
        }
        drop((left, waits, pin, before));
        w.net.lock().unwrap().alone.clear();
        w.run(Duration::from_millis(100));
        assert!(s.serves(), "it led all the time");
        assert!(poll(&mut waiter(&s, "a")).unwrap().is_ok());
        assert_eq!(s.oldest_view(), Ok(None), "old rows are kept for nobody");
    });
}

/// A session writes for itself, and nobody else is there to write what a leader of another group sent
/// meanwhile.
#[test]
fn a_follower_s_entries_do_not_wait_for_a_tick() {
    common::run(async {
        let mut w = (0..100)
            .map(|seed| {
                let mut w = World::new(seed, 3, 2);
                w.start_all();
                (w.elect(1), w.elect(2), w)
            })
            .find(|(one, two, _)| one != two)
            .unwrap();
        let (one, two, w) = (w.0, w.1, &mut w.2);
        w.run(seconds(1));
        let (s, other) = (w.store(one, 1), w.store(two, 2));
        w.net.lock().unwrap().clear();
        let mut sent: Vec<Pinned<_>> = Vec::new();
        for i in 0..4 {
            let t = begin(&other, ReadCommitted);
            t.write(&key(&format!("{i}")), Some(b"1")).unwrap();
            sent.push(Box::pin(async move { t.commit().await }));
            assert!(poll(&mut sent[i]).is_none());
        }
        let mut entries = w.net.lock().unwrap().take(two, one);
        assert_eq!(entries.len(), 4);
        entries.reverse();
        let disk = w.nodes[&one].disk.clone();
        let nodes: Vec<_> = (1..=3).map(|id| (id, w.store(id, 1))).collect();
        let (net, hears, mut entries) = (w.net.clone(), s.clone(), entries);
        disk.0.lock().unwrap().during_sync = Some(Box::new(move || {
            // More come at every flush, and the session does not stay for all of them.
            if let Some(m) = entries.pop() {
                hears.receive(two, m).unwrap();
            }
            // The other two are faster than this disk, and enough.
            for (id, follower) in nodes.iter().filter(|(id, _)| *id != one) {
                let sent = net.lock().unwrap().take(one, *id);
                sent.into_iter()
                    .for_each(|m| follower.receive(one, m).unwrap());
                let acks = net.lock().unwrap().take(*id, one);
                acks.into_iter()
                    .for_each(|m| hears.receive(*id, m).unwrap());
            }
        }));
        let before = disk.syncs();
        let t = begin(&s, ReadCommitted);
        t.write(&key("a"), Some(b"1")).unwrap();
        let mut c: Pinned<_> = Box::pin(async move { t.commit().await });
        assert_eq!(poll(&mut c), Some(Ok(Ended::Committed)));
        disk.0.lock().unwrap().during_sync = None;
        assert_eq!(disk.syncs(), before + 2);
    });
}

#[test]
fn a_commit_without_a_second_copy_is_not_acknowledged() {
    common::run(async {
        let mut w = World::new(2, 3, 1);
        w.start_all();
        let id = w.elect(1);
        let s = w.store(id, 1);
        w.net.lock().unwrap().alone.insert(id);
        let t = begin(&s, ReadCommitted);
        t.write(&key("a"), Some(b"1")).unwrap();
        let mut c: Pinned<_> = Box::pin(async move { t.commit().await });
        for _ in 0..500 {
            assert!(poll(&mut c).is_none(), "acknowledged by one disk");
            w.step();
        }
        w.run(seconds(2));
        assert_eq!(poll(&mut c), Some(Err(StoreError::Unknown)));
    });
}

/// Rows folded by one leader, and those it had only in its log, are the next one's.
/// What the log cannot take is refused for certain, not left waiting.
#[test]
fn a_commit_that_the_log_has_no_room_for_fails_at_once() {
    common::run(async {
        let mut w = World::new(6, 3, 1);
        w.settings.txn.max_write_bytes = 1_000;
        w.settings.log.raft.max_uncommitted_bytes = 1;
        w.start_all();
        let id = w.elect(1);
        let s = w.store(id, 1);
        put(&mut w, &s, "a", "1").await.unwrap();
        w.net.lock().unwrap().alone.insert(id);
        let full = StoreError::Txn(TxnError::LogBackpressure);
        let mut waiting: Vec<Pinned<Result<Ended, StoreError>>> = Vec::new();
        let mut refused = false;
        for i in 0..8 {
            let t = begin(&s, ReadCommitted);
            t.view().unwrap();
            assert!(s.oldest_view().unwrap().is_some());
            t.write(&key(&format!("k{i}")), Some(&[0; 800])).unwrap();
            waiting.push(Box::pin(async move { t.commit().await }));
            w.step();
            waiting.retain_mut(|c| match poll(c) {
                Some(r) => {
                    assert_eq!(r.err(), Some(full));
                    refused = true;
                    false
                }
                None => true,
            });
        }
        assert!(refused && s.serves(), "while its lease runs on");
    });
}

#[test]
fn the_next_leader_has_the_files_and_the_log() {
    common::run(async {
        let mut w = World::new(3, 3, 2);
        (w.cell, w.settings) = (Some(Cell::default()), small());
        w.start_all();
        // Two groups that write the same keys: each has its own.
        for round in 0..2 {
            for group in 1..=2 {
                let s = leader(&mut w, group);
                for i in 0..40 {
                    let v = format!("{group}-{round}-{i}");
                    put(&mut w, &s, &format!("{i:02}"), &v).await.unwrap();
                }
                w.until(s.maintain()).await.unwrap();
                put(&mut w, &s, "after", &format!("{group}-{round}"))
                    .await
                    .unwrap();
            }
            let folded = w.cell.as_ref().unwrap().served();
            assert!(folded[1] > 0, "it wrote files");
            let old = w.elect(1);
            w.net.lock().unwrap().alone.insert(old);
            w.run(seconds(3));
            for group in 1..=2 {
                let id = w.elect(group);
                assert_ne!(id, old);
                let s = w.store(id, group);
                for i in [0, 7, 39] {
                    let v = get(&mut w, &s, &format!("{i:02}")).await;
                    assert_eq!(v, Some(format!("{group}-{round}-{i}")));
                }
                let v = get(&mut w, &s, "after").await;
                assert_eq!(v, Some(format!("{group}-{round}")));
            }
            w.net.lock().unwrap().alone.clear();
            w.run(seconds(1));
        }
    });
}

fn mac() -> MacKey {
    MacKey::from_slice(&[7; 32])
}

/// Steps of 1 ms that [`half_lost`] waits after the loss.
const LONG: u64 = 30_000;

/// Six nodes, three of which are lost for good.
async fn half_lost(seed: u64, with_records: bool) -> (World, Vec<u64>) {
    let mut w = World::new(seed, 6, 1);
    w.start_all();
    let s = leader(&mut w, 1);
    put(&mut w, &s, "a", "1").await.unwrap();
    let lost = [s.leader().unwrap(), 1, 2, 3, 4];
    let mut gone: Vec<u64> = Vec::new();
    for id in lost {
        if gone.len() < 3 && !gone.contains(&id) {
            gone.push(id);
        }
    }
    drop(s);
    let mut cell = Cell::default();
    let left: Vec<u64> = (1..=6).filter(|id| !gone.contains(id)).collect();
    // They run beside the nodes.
    let mut keepers: Vec<Pinned<()>> = Vec::new();
    if with_records {
        for &id in &left {
            cell.shared(id);
            let blob = cell.blob.clone().unwrap();
            let client = ConfigClient::new(blob, 7, mac(), id, id << 32);
            let s = w.store(id, 1);
            keepers.push(Box::pin(async move { s.keep_config(client, drop).await }));
        }
    }
    w.cell = None;
    let served = cell.served();
    for k in &mut keepers {
        assert!(poll(k).is_none());
    }
    assert_eq!(
        cell.served(),
        served,
        "nothing is asked for while all is well"
    );
    for id in gone {
        w.crash(id);
    }
    let mut back = None;
    for t in 0..LONG {
        w.step();
        for k in &mut keepers {
            let _ = poll(k);
        }
        tokio::task::yield_now().await;
        if back.is_none() && !w.serving(1).is_empty() {
            back = Some(t);
        }
    }
    assert_eq!(back.is_some(), with_records);
    if let Some(t) = back {
        // Ten seconds without a leader, an election timeout before them, and two for the rest.
        assert!(t < 15_000, "seed {seed}: served after {t} ms");
        let [gets, puts, _, lists] = cell.served();
        assert!(gets > 0 && puts > 0 && lists == 0);
        let (r, record) = (cell.blob.as_ref().unwrap(), config::key(7, 1));
        let r = r.get(
            &record,
            pscale_blob::ByteRange::Full,
            pscale_blob::Priority::Foreground,
        );
        let r = config::decode(&mac(), 1, &r.await.unwrap().bytes).unwrap();
        assert_eq!(r.voters.iter().copied().collect::<Vec<_>>(), left);
        assert!(r.epoch > 0);
        // Once it is over nothing is asked for.
        let before = cell.objects.served(Op::Get) + cell.objects.served(Op::Put);
        for _ in 0..15_000 {
            w.step();
            for k in &mut keepers {
                let _ = poll(k);
            }
            tokio::task::yield_now().await;
        }
        let after = cell.objects.served(Op::Get) + cell.objects.served(Op::Put);
        assert_eq!(before, after);
    }
    (w, left)
}

#[test]
fn a_group_that_lost_its_quorum_is_recovered_through_the_object_store() {
    common::run(async {
        let (mut w, left) = half_lost(4, true).await;
        let id = w.elect(1);
        assert!(left.contains(&id));
        let s = w.store(id, 1);
        assert_eq!(get(&mut w, &s, "a").await.as_deref(), Some("1"));
        put(&mut w, &s, "a", "2").await.unwrap();
    });
}

#[test]
fn without_an_object_store_it_waits_for_its_quorum() {
    common::run(async {
        let (mut w, left) = half_lost(4, false).await;
        assert!(w.serving(1).is_empty());
        let lost = (1..=6).find(|id| !left.contains(id)).unwrap();
        w.start(lost);
        let s = leader(&mut w, 1);
        assert_eq!(get(&mut w, &s, "a").await.as_deref(), Some("1"));
        // It asked three times, and would be answered once.
        let mut cell = Cell::default();
        cell.shared(9);
        let client = ConfigClient::new(cell.blob.clone().unwrap(), 7, mac(), 9, 1);
        let asked = w.store(left[0], 1);
        let mut keeper: Pinned<()> = Box::pin(async move { asked.keep_config(client, drop).await });
        for _ in 0..100 {
            assert!(poll(&mut keeper).is_none());
            tokio::task::yield_now().await;
        }
        assert_eq!(cell.served()[..2], [1, 1]);
    });
}

#[test]
fn a_node_does_not_open_the_log_of_a_group_it_is_not_in() {
    let mut w = World::new(5, 3, 2);
    w.start_all();
    w.elect(2);
    w.nodes.get_mut(&1).unwrap().store = None;
    w.groups.pop();
    let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.start(1)));
    let e = *e.unwrap_err().downcast::<String>().unwrap();
    assert!(e.contains("the log holds group 2"), "{e}");
}

#[test]
fn what_is_no_message_of_the_log_is_refused() {
    let mut w = World::new(6, 3, 1);
    w.start_all();
    let s = w.store(1, 1);
    assert!(s.receive(2, Bytes::from_static(b"\x09")).is_err());
    assert!(s.receive(2, Bytes::from_static(b"\x02")).is_ok());
    assert!(s.group(9).is_none());
    // A server of one node hears nobody.
    let one = common::open(&common::Disk::default());
    assert!(one.receive(2, Bytes::from_static(b"\x09")).is_ok());
    assert!(one.serves() && one.leader() == Some(1));
}

/// Those left all notice at about the same time, so this is a race each time (NFR-A3: 30 s).
#[test]
fn survivors_that_race_to_recover_a_group_are_done_in_time() {
    common::run(async {
        for seed in 0..16 {
            half_lost(seed, true).await;
        }
    });
}

/// What a leader counted in its first term may have been given out by the one between.
#[test]
fn a_store_of_one_term_begins_nothing_in_a_later_one() {
    common::run(async {
        let mut w = World::new(5, 3, 1);
        w.start_all();
        let id = w.elect(1);
        let all = w.store(id, 1);
        let (term, first) = all.in_this_term().unwrap();
        put(&mut w, &first, "a", "1").await.unwrap();
        w.net.lock().unwrap().alone.insert(id);
        w.run(seconds(2));
        assert!(all.in_this_term().is_none());
        let next = w.elect(1);
        w.net.lock().unwrap().alone.clear();
        w.run(seconds(1));
        // It leads again.
        w.net.lock().unwrap().alone.extend([next]);
        while w.serving(1) != [id] {
            assert!(w.time.ms() < 600_000, "never again");
            w.run(seconds(1));
            let other = w.serving(1).first().copied().filter(|&n| n != id);
            if let Some(other) = other {
                w.net.lock().unwrap().alone = [other].into();
            }
        }
        let opts = pscale_txn::BeginOptions::new(ReadCommitted);
        let began = first.begin(opts, pscale_store::Limits::default());
        assert_eq!(began.err(), Some(StoreError::NotServing));
        let (later, second) = all.in_this_term().unwrap();
        assert!(later > term);
        assert_eq!(get(&mut w, &second, "a").await.as_deref(), Some("1"));
    });
}
