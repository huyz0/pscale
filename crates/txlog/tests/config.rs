//! AC-17: the config record through `pscale-blob` on `MemStore`: one GET to read, one
//! conditional PUT to write (create-only first), MACed and bound to its group, an ambiguous
//! write settled by reading back, and a membership change costing one GET and two PUTs while
//! commits cost nothing.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::solo::{G, exchange, pair};
use pscale_blob::{
    Blob, BlobError, BlobSettings, Faults, MemStore, Op, Version, VirtualTime, block_on,
};
use pscale_crypto::MacKey;
use pscale_raft::{ConfigRecord, Membership};
use pscale_txlog::config::{self, ConfigClient, ConfigError};
use pscale_txlog::{CasOrigin, ConfigRequest};

const CLUSTER: u64 = 0xc1;

fn mac() -> MacKey {
    MacKey::from_slice(&[7; 32])
}

fn record(epoch: u64) -> ConfigRecord {
    ConfigRecord {
        epoch,
        claimed: epoch + 2,
        seq: 3,
        voters: [1, 2, 3].into(),
        outgoing: [1, 2, 3, 4].into(),
        learners: [9].into(),
        term: 5,
    }
}

fn store(seed: u64) -> (VirtualTime, Arc<MemStore>, ConfigClient, Blob) {
    let time = VirtualTime::new();
    let mem = Arc::new(MemStore::new(Arc::new(time.clone()), seed));
    let blob = Blob::new(
        mem.clone(),
        Arc::new(time.clone()),
        BlobSettings::default(),
        seed,
    );
    let client = ConfigClient::new(blob.clone(), CLUSTER, mac(), 1, seed << 32);
    (time, mem, client, blob)
}

#[test]
fn a_record_round_trips_and_a_moved_or_altered_one_is_refused() {
    let r = record(2);
    let b = config::encode(&mac(), G, 1, 42, &r);
    assert_eq!(config::decode(&mac(), G, &b).unwrap(), r);
    assert!(matches!(
        config::decode(&mac(), G + 1, &b),
        Err(ConfigError::Integrity)
    ));
    assert!(matches!(
        config::decode(&MacKey::from_slice(&[8; 32]), G, &b),
        Err(ConfigError::Integrity)
    ));
    for cut in [0, 10, b.len() - 1] {
        assert!(matches!(
            config::decode(&mac(), G, &b[..cut]),
            Err(ConfigError::Integrity)
        ));
    }
    let mut flipped = b.to_vec();
    flipped[20] ^= 1;
    assert!(matches!(
        config::decode(&mac(), G, &flipped),
        Err(ConfigError::Integrity)
    ));
    // A well-tagged record of another format, or with trailing bytes, is refused too.
    for edit in [4usize, usize::MAX] {
        let mut body = b[..b.len() - 32].to_vec();
        if edit == usize::MAX {
            body.push(0);
        } else {
            body[edit] = 9;
        }
        let tag = mac().sign(&body);
        body.extend_from_slice(&tag);
        assert!(matches!(
            config::decode(&mac(), G, &body),
            Err(ConfigError::Integrity)
        ));
    }
    assert_eq!(
        config::key(CLUSTER, G).as_str(),
        "txlog/00000000000000c1/7/config"
    );
}

#[test]
fn reads_and_writes_cost_one_request_each() {
    let (time, _mem, mut c, blob) = store(1);
    block_on(&time, async {
        assert!(c.read(G).await.unwrap().is_none(), "none written yet");
        let v1 = c.cas(G, None, &record(0)).await.unwrap().expect("created");
        assert_eq!(
            c.cas(G, None, &record(0)).await.unwrap(),
            None,
            "create-only"
        );
        let (r, v) = c.read(G).await.unwrap().unwrap();
        assert_eq!((r, &v), (record(0), &v1));
        let v2 = c
            .cas(G, Some(v1.clone()), &record(1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c.cas(G, Some(v1), &record(2)).await.unwrap(), None, "stale");
        assert_eq!(c.read(G).await.unwrap().unwrap(), (record(1), v2));
    });
    let m = blob.meter();
    assert_eq!((m.count(Op::Get), m.count(Op::Put)), (3, 4));
}

#[test]
fn an_ambiguous_write_is_read_back() {
    let mut settled = 0;
    for seed in 0..40 {
        let (time, mem, mut c, blob) = store(seed);
        block_on(&time, async {
            let v = c.cas(G, None, &record(0)).await.unwrap().unwrap();
            mem.set_faults(Faults {
                lost_response: 0.5,
                ..Faults::NONE
            });
            let r = c.cas(G, Some(v), &record(1)).await;
            mem.set_faults(Faults::NONE);
            let now = c.read(G).await.unwrap().unwrap().0;
            match r {
                // Success, whether answered or read back, means our record is there.
                Ok(Some(_)) => assert_eq!(now, record(1)),
                Err(ConfigError::Blob(BlobError::Ambiguous)) => {}
                other => panic!("seed {seed}: {other:?}"),
            }
            if blob.meter().readbacks > 0 && r.is_ok() {
                settled += 1;
            }
        });
    }
    assert!(settled > 0, "some lost answer was settled by reading back");
}

#[test]
fn a_membership_change_costs_one_get_and_two_puts_and_commits_cost_none() {
    let (time, _mem, mut c, blob) = store(3);
    let (mut a, mut ha, mut b, mut hb) = pair();
    let initial = ConfigRecord {
        voters: [a.id(), b.id()].into(),
        ..ConfigRecord::default()
    };
    block_on(&time, c.cas(G, None, &initial)).unwrap();
    let before = blob.meter();
    // Commits: no request.
    for i in 0..20u8 {
        a.submit(&mut ha, G, 10, &[i]).unwrap();
        a.close_windows(&mut ha);
        exchange(&mut a, &mut ha, &mut b, &mut hb);
    }
    assert_eq!(blob.meter().count(Op::Get), before.count(Op::Get));
    assert_eq!(blob.meter().count(Op::Put), before.count(Op::Put));
    // Remove node b: read, CAS joint, enter, CAS new, leave.
    a.change_membership(&mut ha, G, BTreeSet::from([a.id()]), BTreeSet::new())
        .unwrap();
    for _ in 0..100 {
        for req in std::mem::take(&mut ha.config) {
            match req {
                ConfigRequest::Read { group } => {
                    let (rec, v) = block_on(&time, c.read(group)).unwrap().unwrap();
                    a.config_read(&mut ha, group, rec, v);
                }
                ConfigRequest::Cas {
                    group,
                    origin,
                    expected,
                    record,
                } => {
                    assert!(matches!(origin, CasOrigin::Leader(_)));
                    let v: Option<Version> =
                        block_on(&time, c.cas(group, expected, &record)).unwrap();
                    a.cas_done(&mut ha, group, origin, v);
                }
            }
        }
        exchange(&mut a, &mut ha, &mut b, &mut hb);
        a.tick(&mut ha);
        b.tick(&mut hb);
    }
    assert_eq!(a.raft(G).unwrap().membership(), &Membership::new([a.id()]));
    let (rec, _) = block_on(&time, c.read(G)).unwrap().unwrap();
    assert_eq!(rec.voters, BTreeSet::from([a.id()]));
    assert!(rec.outgoing.is_empty());
    let after = blob.meter();
    // One GET by the leader before the change (the last read here is the test's own).
    assert_eq!(after.count(Op::Get) - before.count(Op::Get), 2);
    assert_eq!(after.count(Op::Put) - before.count(Op::Put), 2);
}

#[test]
fn whoever_comes_second_to_make_a_record_gets_the_firsts() {
    let (time, _mem, mut c, _) = store(5);
    let (made, version) = block_on(&time, c.make(G, record(1))).unwrap().unwrap();
    assert_eq!(made, record(1));
    let second = block_on(&time, c.make(G, record(2))).unwrap().unwrap();
    assert_eq!(second, (record(1), version));
}
