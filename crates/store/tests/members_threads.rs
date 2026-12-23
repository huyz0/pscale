//! Three nodes on threads that run at once: a commit wakes whoever waits for it, whichever thread
//! writes, hears or ticks.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use common::{Disk, Seeded, begin_with, key};
use pscale_raft::NodeId;
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_store::{Cluster, GroupSettings, Keys, Later, Limits, Peers, Pipe, Settings, Store};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::ReadCommitted;

#[derive(Clone, Copy)]
struct Since(Instant);

impl Clock for Since {
    fn now(&self) -> SimTime {
        SimTime::ZERO + self.0.elapsed()
    }
}

type Queues = BTreeMap<(NodeId, NodeId), mpsc::Sender<Bytes>>;

/// A queue to each node for each sender, and a thread that hears it.
struct Links {
    from: NodeId,
    to: Arc<OnceLock<Queues>>,
}

impl Peers for Links {
    fn send(&self, to: NodeId, message: &[u8]) {
        if let Some(all) = self.to.get() {
            let _ = all[&(self.from, to)].send(Bytes::copy_from_slice(message));
        }
    }
    fn tell(&self, _: GroupId, _: &[u8]) {}
    fn tell_all(&self, _: &[u8]) {}
    fn open(&self, _: Option<NodeId>, _: GroupId) -> Later<'_, Option<Box<dyn Pipe>>> {
        Box::pin(std::future::ready(None))
    }
}

#[test]
fn commits_of_many_sessions_are_all_told() {
    let clock = Since(Instant::now());
    let links = Arc::new(OnceLock::new());
    let open = |id: NodeId| {
        let disk = Disk::default();
        disk.0.lock().unwrap().sync_takes = Duration::from_micros(100);
        let cluster = Cluster {
            node: id,
            uptime: Box::new(clock),
            peers: Arc::new(Links {
                from: id,
                to: Arc::clone(&links),
            }),
        };
        let group = GroupSettings {
            id: 1,
            voters: vec![1, 2, 3],
            files: None,
        };
        let settings = Settings {
            seed: id,
            ..Settings::default()
        };
        let keys = Keys::new(Seeded(Entropy::new(id)));
        let s = Store::join(disk, keys, clock, settings, vec![group], cluster);
        (id, s.unwrap())
    };
    let stores: BTreeMap<NodeId, Store> = (1..=3).map(open).collect();
    let mut to = BTreeMap::new();
    for from in 1..=3 {
        for (&id, s) in &stores {
            let (tx, rx) = mpsc::channel::<Bytes>();
            to.insert((from, id), tx);
            let s = s.clone();
            thread::spawn(move || {
                for m in rx {
                    s.receive(from, m).unwrap();
                }
            });
        }
    }
    assert!(links.set(to).is_ok());
    for s in stores.values() {
        let s = s.clone();
        thread::spawn(move || {
            while s.tick().is_ok() {
                thread::sleep(Duration::from_millis(10));
            }
        });
    }
    let leader = loop {
        if let Some(s) = stores.values().find(|s| s.serves()) {
            break s.clone();
        }
        assert!(clock.0.elapsed() < Duration::from_secs(30), "no leader");
        thread::sleep(Duration::from_millis(5));
    };
    const SESSIONS: u64 = 32;
    const EACH: u64 = 100;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let session = |n: u64| {
            let s = leader.clone();
            tokio::spawn(async move {
                for i in 0..EACH {
                    let t = begin_with(&s, ReadCommitted, Limits::default()).unwrap();
                    t.write(&key(&format!("{n:03}-{i:03}")), Some(b"1"))
                        .unwrap();
                    let told = tokio::time::timeout(Duration::from_secs(20), t.commit());
                    told.await.expect("nobody told it").unwrap();
                }
            })
        };
        for s in (0..SESSIONS).map(session).collect::<Vec<_>>() {
            s.await.unwrap();
        }
        let rows = common::dump(&leader).await;
        assert_eq!(rows.len() as u64, SESSIONS * EACH);
    });
}
