//! `Connection` driven directly, for what the oracle conversations cannot
//! reach: results larger than the flush threshold (simple and extended), an
//! engine error in the middle of an `Execute`, a transport that fails, the
//! AC-11 message bound and buffers falling back to their idle size.

#[path = "support/table_service.rs"]
mod table_service;

use std::io;
use std::sync::Arc;

use pscale_wire::budget::MemoryBudget;
use pscale_wire::testkit::{CountingRandom, ROWS, message, messages, now};
use pscale_wire::{CancelFlag, Flow, IDLE_BUFFER};
use table_service::*;

#[test]
fn a_large_simple_result_is_flushed_as_it_goes() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    conn.feed(&query("big"));
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert!(
        io.0.len() >= 3,
        "flushed during the statement: {} writes",
        io.0.len()
    );
    let t = tags(&io);
    assert_eq!(t.iter().filter(|&&t| t == b'D').count(), 3 * ROWS);
    assert_eq!(&t[t.len() - 2..], b"CZ");
    // Input and output each back at their idle size: shrunk, not freed.
    assert_eq!(conn.buffer_capacity(), 2 * IDLE_BUFFER);
}

#[test]
fn a_large_execute_is_flushed_as_it_goes_and_an_engine_error_ends_the_batch() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"\0big\0\0\0");
    m.extend(message(b'B', b"\0\0\0\0\0\0\0\0"));
    m.extend(message(b'E', b"\0\0\0\0\0"));
    m.extend(message(b'P', b"f\0fail\0\0\0"));
    m.extend(message(b'B', b"p\0f\0\0\0\0\0\0\0"));
    m.extend(message(b'E', b"p\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    // The portal is gone after the Sync: executing it again is 34000.
    m.extend(message(b'E', b"p\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert!(io.0.len() >= 3, "{} writes", io.0.len());
    let all = io.0.concat();
    let msgs = messages(&all);
    let t: Vec<u8> = msgs.iter().map(|m| m.0).collect();
    // Rows sent before the engine's error stay sent, as in Postgres.
    assert_eq!(t.iter().filter(|&&t| t == b'D').count(), 5 * ROWS);
    let tail: Vec<u8> = t.iter().copied().filter(|&t| t != b'D').collect();
    assert_eq!(tail, b"12C12EZEZ");
    let errors: Vec<&[u8]> = msgs.iter().filter(|m| m.0 == b'E').map(|m| m.1).collect();
    let has = |e: &[u8], s: &[u8]| e.windows(s.len()).any(|w| w == s);
    assert!(has(errors[0], b"C22012\0"));
    assert!(has(errors[1], b"Mportal \"p\" does not exist\0"));
}

#[test]
fn a_message_over_the_bound_closes_before_its_body_is_buffered() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Vec::new();
    // A Query declaring 2 MiB with only its header sent: refused at the header.
    let mut m = vec![b'Q'];
    m.extend_from_slice(&((2u32 << 20) + 4).to_be_bytes());
    conn.feed(&m);
    assert_eq!(
        now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap(),
        Flow::Close
    );
    assert!(io.is_empty(), "closed with no reply");
    // Once closed, further input is not read.
    conn.feed(&query("SELECT 1"));
    assert_eq!(
        now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap(),
        Flow::Close
    );
    assert!(io.is_empty());
}

#[test]
fn buffers_fall_back_to_idle_size_after_a_large_message() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Vec::new();
    let big = "x".repeat(512 << 10);
    conn.feed(&query(&big));
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(messages(&io).last().unwrap().0, b'Z');
    // Input and output each back at their idle size: shrunk, not freed.
    assert_eq!(conn.buffer_capacity(), 2 * IDLE_BUFFER);
    // A message arriving in pieces is held until complete.
    io.clear();
    let q = query("SELECT 2");
    conn.feed(&q[..3]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert!(io.is_empty());
    conn.feed(&q[3..]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(messages(&io).last().unwrap().0, b'Z');
}

#[test]
fn a_failing_transport_is_an_error_not_a_panic() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    conn.feed(&query("big"));
    let err = now(conn.process(&svc, &mut CountingRandom(0), &mut Broken)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    let mut conn = ready(svc, 1 << 20);
    conn.feed(&message(b'H', b""));
    let err = now(conn.process(&svc, &mut CountingRandom(0), &mut Broken)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn each_ready_for_query_goes_out_at_once() {
    // As Postgres flushes at `ReadyForQuery`: the first query's reply does
    // not wait for the second query to run, and is one write.
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = query("SELECT 0");
    m.extend(query("SELECT 0"));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let writes: Vec<Vec<u8>> =
        io.0.iter()
            .map(|w| messages(w).iter().map(|m| m.0).collect())
            .collect();
    assert_eq!(writes, [b"TCZ".to_vec(), b"TCZ".to_vec()]);
}

#[test]
fn a_cancel_before_a_message_is_read_in_full_is_dropped() {
    let svc = service();
    let cancel = CancelFlag::new();
    let mut conn = ready_with(svc, 1 << 20, cancel.clone());
    let q = query("SELECT 0");
    // Set while idle, as the listener waits in its read after `input()`.
    let mut io = Writes::default();
    let input = conn.input();
    cancel.cancel();
    input.extend_from_slice(&q);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"TCZ");
    // Set while the command is half read: Postgres drops that one too.
    let mut io = Writes::default();
    conn.feed(&q[..2]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    cancel.cancel();
    conn.feed(&q[2..]);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"TCZ");
    // Set while a pipeline waits behind a running statement: the next one runs.
    let mut io = Writes::default();
    conn.feed(&q);
    conn.feed(&q);
    cancel.cancel();
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"TCZTCZ");
}

/// `Execute` with a row limit, where the engine sends at most one batch per
/// call: the wire counts the rows sent and asks only for what is left.
#[test]
fn a_row_limit_spans_engine_calls() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"\0big\0\0\0");
    m.extend(message(b'B', b"\0\0\0\0\0\0\0\0"));
    m.extend(message(
        b'E',
        &[&b"\0"[..], &3000u32.to_be_bytes()].concat(),
    ));
    m.extend(message(b'E', b"\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let t = tags(&io);
    let at = t.iter().position(|&t| t == b's').expect("PortalSuspended");
    assert_eq!(t[..at].iter().filter(|&&t| t == b'D').count(), 3000);
    assert_eq!(
        t[at..].iter().filter(|&&t| t == b'D').count(),
        3 * ROWS - 3000
    );
    let rest: Vec<u8> = t.iter().copied().filter(|&t| t != b'D').collect();
    assert_eq!(rest, b"12sCZ");
}

/// A named portal and the unnamed one live side by side in a transaction.
#[test]
fn a_named_portal_leaves_the_unnamed_one_alone() {
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"s\0SELECT 0\0\0\0");
    m.extend(message(b'B', b"\0s\0\0\0\0\0\0\0"));
    m.extend(message(b'B', b"p\0s\0\0\0\0\0\0\0"));
    m.extend(message(b'E', b"\0\0\0\0\0"));
    m.extend(message(b'E', b"p\0\0\0\0\0"));
    m.extend(message(b'S', b""));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let all = io.0.concat();
    assert_eq!(tags(&io), b"122CCZ", "{:?}", String::from_utf8_lossy(&all));
}

#[test]
fn a_pipeline_of_describes_is_written_as_it_grows() {
    // The connection's flush threshold.
    const FLUSH_AT: usize = 32 << 10;
    let svc = service();
    let mut conn = ready(svc, 1 << 20);
    let mut io = Writes::default();
    let mut m = message(b'P', b"s\0SELECT 0\0\0\0");
    for _ in 0..5_000 {
        m.extend(message(b'D', b"Ss\0"));
    }
    m.extend(message(b'S', &[]));
    conn.feed(&m);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    let total: usize = io.0.iter().map(Vec::len).sum();
    let largest = io.0.iter().map(Vec::len).max().unwrap();
    assert!(total > 4 * FLUSH_AT, "{total}");
    assert!(largest < FLUSH_AT + 1024, "one write held {largest} bytes");
    assert!(conn.buffer_capacity() <= 2 * IDLE_BUFFER);
}

#[test]
fn a_larger_message_behind_a_large_one_takes_only_the_difference() {
    let svc = service();
    let budget = Arc::new(MemoryBudget::new(1 << 21));
    let mut conn = ready(svc, 1 << 22).with_budget(Arc::clone(&budget));
    let (a, b) = (query(&"x".repeat(600_000)), query(&"y".repeat(900_000)));
    // A small message, the first large one whole, then the second's head:
    // the handled messages are dropped before the room for it is reserved.
    let mut first = query("a");
    first.extend_from_slice(&a);
    first.extend_from_slice(&b[..1_000]);
    let mut io = Writes::default();
    conn.feed(&first);
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(budget.left(), (1 << 21) - (b.len() - IDLE_BUFFER));
    // What the buffers hold beyond their idle size is what was charged.
    let charged = (1 << 21) - budget.left();
    assert!(
        conn.buffer_capacity() <= charged + 2 * IDLE_BUFFER,
        "{} held for {charged} charged",
        conn.buffer_capacity()
    );
    let before = conn.buffer_capacity();
    conn.feed(&b[1_000..]);
    assert_eq!(
        conn.buffer_capacity(),
        before,
        "the room was reserved in full"
    );
    now(conn.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(budget.left(), 1 << 21);
}

#[test]
fn large_messages_share_the_node_budget_and_return_it() {
    let svc = service();
    let budget = Arc::new(MemoryBudget::new(1 << 20));
    let mut a = ready(svc, 1 << 21).with_budget(Arc::clone(&budget));
    let mut b = ready(svc, 1 << 21).with_budget(Arc::clone(&budget));
    let big = query(&"x".repeat(700_000));
    let (head, rest) = big.split_at(1_000);
    // The first connection reserves its message's length, and exactly that.
    let mut io = Writes::default();
    a.feed(head);
    now(a.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(budget.left(), (1 << 20) - (big.len() - IDLE_BUFFER));
    assert!(a.buffer_capacity() <= big.len() + IDLE_BUFFER);
    // The second cannot: it is refused with 53200 before its body is read.
    let mut io_b = Writes::default();
    b.feed(head);
    let flow = now(b.process(&svc, &mut CountingRandom(0), &mut io_b)).unwrap();
    assert!(matches!(flow, Flow::Close));
    let refused = io_b.0.concat();
    assert!(refused.windows(7).any(|w| w == b"C53200\0"));
    assert!(b.buffer_capacity() <= 2 * IDLE_BUFFER);
    // Once the first message is handled the budget is whole again.
    a.feed(rest);
    now(a.process(&svc, &mut CountingRandom(0), &mut io)).unwrap();
    assert_eq!(tags(&io), b"TCZ");
    assert_eq!(budget.left(), 1 << 20);
    // A connection dropped mid-message returns its share too.
    let mut c = ready(svc, 1 << 21).with_budget(Arc::clone(&budget));
    c.feed(head);
    now(c.process(&svc, &mut CountingRandom(0), &mut Writes::default())).unwrap();
    assert!(budget.left() < 1 << 20);
    drop(c);
    assert_eq!(budget.left(), 1 << 20);
}
