//! AC-18: the hot paths allocate nothing once warm. A 2,048-row batch encodes
//! with no allocation once the output buffer has grown, and a prepared
//! statement's `Bind`, `Describe`, `Execute` and `Sync` round trip through
//! `Connection` allocates nothing with a constant engine.

use std::alloc::System;
use std::sync::{Mutex, MutexGuard, PoisonError};

use pscale_wire::Format;
use pscale_wire::rows::{Batch, encode};
use pscale_wire::testkit::{
    ConstService, CountingRandom, Table, logged_in, message, messages, now,
};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The counters are process-wide: tests that read them take turns.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The allocations and reallocations of the quietest of three calls of `f`: the test runner's own
/// thread may allocate during one, and what `f` itself allocates is in all of them.
fn fewest(mut f: impl FnMut()) -> (usize, usize) {
    let counted = (0..3).map(|_| {
        let region = Region::new(GLOBAL);
        f();
        let stats = region.change();
        (stats.allocations, stats.reallocations)
    });
    counted.min().expect("three calls")
}

#[test]
fn encoding_a_batch_allocates_nothing_once_warm() {
    let _turn = turn();
    let table = Table::default();
    let columns = table.columns();
    let batch = Batch {
        columns: &columns,
        rows: table_rows(),
        selection: None,
    };
    for formats in [[Format::Text; 4], [Format::Binary; 4]] {
        let mut out = Vec::new();
        encode(&mut out, &batch, &formats);
        let mut n = 0;
        let counted = fewest(|| {
            out.clear();
            n = encode(&mut out, &batch, &formats);
        });
        assert_eq!(n, table_rows());
        assert_eq!(counted, (0, 0), "{formats:?}");
    }
}

fn table_rows() -> usize {
    pscale_wire::testkit::ROWS
}

/// `Bind` (unnamed portal, statement `s`, binary result), `Describe` portal,
/// `Execute`, `Sync`: what libpq sends for `PQexecPrepared`.
pub fn round_trip() -> Vec<u8> {
    let mut v = message(b'B', b"\0s\0\0\0\0\0\0\x01\0\x01");
    v.extend(message(b'D', b"P\0"));
    v.extend(message(b'E', b"\0\0\0\0\0"));
    v.extend(message(b'S', b""));
    v
}

#[test]
fn a_prepared_round_trip_allocates_nothing() {
    let _turn = turn();
    let svc = ConstService::default();
    let mut rng = CountingRandom(0);
    let mut conn = logged_in(&svc, &mut rng, "postgres", "secret");
    let mut io = Vec::new();
    conn.feed(&message(b'P', b"s\0SELECT 1\0\0\0"));
    now(conn.process(&svc, &mut rng, &mut io)).unwrap();
    // As Postgres, `ParseComplete` waits for a `Sync` or `Flush`.
    assert!(io.is_empty());
    conn.feed(&message(b'H', b""));
    now(conn.process(&svc, &mut rng, &mut io)).unwrap();
    assert_eq!(messages(&io)[0].0, b'1');
    let trip = round_trip();
    let mut run = |io: &mut Vec<u8>| {
        io.clear();
        conn.feed(&trip);
        now(conn.process(&svc, &mut rng, io)).unwrap();
    };
    run(&mut io);
    run(&mut io);
    let counted = fewest(|| run(&mut io));
    let tags: Vec<u8> = messages(&io).iter().map(|m| m.0).collect();
    assert_eq!(tags, b"2TDCZ");
    assert_eq!(messages(&io)[2].1, b"\0\x01\0\0\0\x04\0\0\0\x01");
    assert_eq!(counted, (0, 0));
}

/// Two `Bind` + `Execute` of the unnamed portal before one `Sync`: the second
/// `Bind` reuses the first portal's buffers.
#[test]
fn a_pipelined_rebind_allocates_nothing() {
    let _turn = turn();
    let svc = ConstService::default();
    let mut rng = CountingRandom(0);
    let mut conn = logged_in(&svc, &mut rng, "postgres", "secret");
    let mut io = Vec::new();
    conn.feed(&message(b'P', b"s\0SELECT 1\0\0\0"));
    now(conn.process(&svc, &mut rng, &mut io)).unwrap();
    let mut trip = Vec::new();
    for _ in 0..2 {
        trip.extend(message(b'B', b"\0s\0\0\0\0\0\0\x01\0\x01"));
        trip.extend(message(b'E', b"\0\0\0\0\0"));
    }
    trip.extend(message(b'S', b""));
    let mut run = |io: &mut Vec<u8>| {
        io.clear();
        conn.feed(&trip);
        now(conn.process(&svc, &mut rng, io)).unwrap();
    };
    run(&mut io);
    run(&mut io);
    let counted = fewest(|| run(&mut io));
    let tags: Vec<u8> = messages(&io).iter().map(|m| m.0).collect();
    assert_eq!(tags, b"2DC2DCZ");
    assert_eq!(counted, (0, 0));
}
