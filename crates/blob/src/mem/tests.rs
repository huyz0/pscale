use super::*;
use crate::{VirtualTime, block_on};

fn store() -> (VirtualTime, MemStore) {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 7);
    (time, store)
}

fn k(s: &str) -> ObjectKey {
    ObjectKey::new(s).unwrap()
}

#[test]
fn refusals_happen_before_the_request_runs() {
    let (time, store) = store();
    store.set_faults(Faults {
        slowdown: 1.0,
        ..Faults::NONE
    });
    let put = block_on(
        &time,
        store.put(&k("a"), Bytes::from_static(b"x"), PutCondition::None),
    );
    assert_eq!(put, Err(BlobError::SlowDown));
    assert_eq!(store.peek(&k("a")), None);
    store.set_faults(Faults {
        server_error: 1.0,
        ..Faults::NONE
    });
    assert_eq!(
        block_on(&time, store.head(&k("a"))),
        Err(BlobError::Server(500))
    );
    store.set_faults(Faults {
        conflict: 1.0,
        ..Faults::NONE
    });
    let put = block_on(
        &time,
        store.put(&k("a"), Bytes::from_static(b"x"), PutCondition::IfAbsent),
    );
    assert_eq!(put, Err(BlobError::Conflict));
    // Unconditional writes never draw a 409.
    let put = block_on(
        &time,
        store.put(&k("a"), Bytes::from_static(b"x"), PutCondition::None),
    );
    assert!(put.is_ok());
    assert_eq!(store.served(Op::Put), 3);
    assert_eq!(store.served(Op::Head), 1);
}

#[test]
fn a_lost_response_still_applies_the_write() {
    let (time, store) = store();
    store.set_faults(Faults {
        lost_response: 1.0,
        ..Faults::NONE
    });
    let put = block_on(
        &time,
        store.put(&k("a"), Bytes::from_static(b"x"), PutCondition::IfAbsent),
    );
    assert_eq!(put, Err(BlobError::Timeout));
    assert_eq!(store.peek(&k("a")).as_deref(), Some(&b"x"[..]));
}

#[test]
fn latency_runs_on_the_timer_and_slow_requests_take_longer() {
    let (time, store) = store();
    let tag = store.poke(&k("a"), Bytes::from(vec![0u8; 1 << 20]));
    store.set_faults(Faults {
        latency: Duration::from_millis(20),
        per_mib: Duration::from_millis(10),
        ..Faults::NONE
    });
    let got = block_on(&time, store.get(&k("a"), ByteRange::Full)).unwrap();
    assert_eq!((got.version, got.bytes.len()), (tag, 1 << 20));
    assert_eq!(time.now().as_nanos(), 30_000_000);
    store.set_faults(Faults {
        latency: Duration::from_millis(20),
        slow: 1.0,
        slow_factor: 5,
        ..Faults::NONE
    });
    block_on(&time, store.head(&k("a"))).unwrap();
    assert_eq!(time.now().as_nanos(), 130_000_000);
}

#[test]
fn draws_are_reproducible_by_seed() {
    let outcomes = |seed| {
        let time = VirtualTime::new();
        let store = MemStore::new(Arc::new(time.clone()), seed);
        store.set_faults(Faults {
            slowdown: 0.5,
            ..Faults::NONE
        });
        (0..64)
            .map(|_| block_on(&time, store.head(&k("a"))).is_err_and(|e| e == BlobError::SlowDown))
            .collect::<Vec<_>>()
    };
    assert_eq!(outcomes(3), outcomes(3));
    assert_ne!(outcomes(3), outcomes(4));
}

#[test]
fn list_pages_at_a_thousand_and_respects_the_prefix() {
    let (time, store) = store();
    for i in 0..1001 {
        store.poke(&k(&format!("p/{i:05}")), Bytes::new());
    }
    store.poke(&k("o/x"), Bytes::new());
    store.poke(&k("q/x"), Bytes::new());
    // LIST: the test of paging itself.
    let first = block_on(&time, store.list("p/", None)).unwrap();
    assert_eq!((first.keys.len(), first.truncated), (1000, true));
    // LIST: the test of paging itself.
    let rest = block_on(&time, store.list("p/", first.keys.last())).unwrap();
    assert_eq!(rest.keys, [k("p/01000")]);
    assert!(!rest.truncated);
}
