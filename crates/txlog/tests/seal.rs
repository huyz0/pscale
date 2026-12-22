//! AC-13: each database's records of a window are sealed as one segment under their log key
//! with a module-chosen nonce; a segment moved to another group, entry, database or position
//! fails to open; no plaintext reaches the payload.

mod common;

use common::keys::{SealLog, TestCiphers};
use std::rc::Rc;

use pscale_crypto::{Aead, log_key};
use pscale_txlog::{Ciphers, SealError, Sealer, VERSION, sealed_len};

fn sealer() -> Sealer<TestCiphers> {
    Sealer::new(TestCiphers::new(1, [10, 20], SealLog::default()))
}

const MARKER: &[u8] = b"PLAINTEXT-MARKER-0123456789";

fn window() -> Vec<(u64, Vec<u8>)> {
    vec![
        (10, MARKER.to_vec()),
        (20, b"second".to_vec()),
        (10, Vec::new()),
        (20, MARKER.repeat(3)),
    ]
}

fn seal(s: &mut Sealer<TestCiphers>, group: u64, term: u64, index: u64) -> Vec<u8> {
    let w = window();
    let mut out = vec![0xee];
    s.seal(
        group,
        term,
        index,
        w.len(),
        |o| (w[o as usize].0, &w[o as usize].1[..]),
        &mut out,
    )
    .unwrap();
    out.remove(0);
    out
}

fn open(
    s: &mut Sealer<TestCiphers>,
    group: u64,
    term: u64,
    index: u64,
    payload: &[u8],
) -> Result<Vec<(u64, u32, Vec<u8>)>, SealError> {
    let mut got = Vec::new();
    s.open(group, term, index, payload, |db, o, p| {
        got.push((db, o, p.to_vec()))
    })?;
    Ok(got)
}

/// Where each segment starts and ends in a payload.
fn segments(p: &[u8]) -> Vec<(usize, usize)> {
    let n = u32::from_be_bytes(p[1..5].try_into().unwrap());
    let mut at = 5;
    (0..n)
        .map(|_| {
            let len = u32::from_be_bytes(p[at + 12..at + 16].try_into().unwrap()) as usize;
            let end = at + 8 + 4 + 4 + 12 + len + 16;
            let r = (at, end);
            at = end;
            r
        })
        .collect()
}

#[test]
fn a_window_round_trips_and_its_size_is_known_in_advance() {
    let mut s = sealer();
    let p = seal(&mut s, 7, 3, 42);
    let w = window();
    let plain: usize = w.iter().map(|(_, p)| p.len()).sum();
    assert_eq!(p.len(), sealed_len(2, w.len(), plain));
    assert_eq!(segments(&p).len(), 2, "one segment per database");
    let got = open(&mut s, 7, 3, 42, &p).unwrap();
    // Database by database, each in window order.
    let want = vec![
        (10, 0, w[0].1.clone()),
        (10, 2, w[2].1.clone()),
        (20, 1, w[1].1.clone()),
        (20, 3, w[3].1.clone()),
    ];
    assert_eq!(got, want);
    // Sealed from empty, the buffer is exactly full: the entry takes it without a copy.
    let mut out = Vec::new();
    s.seal(
        7,
        3,
        44,
        w.len(),
        |o| (w[o as usize].0, &w[o as usize].1[..]),
        &mut out,
    )
    .unwrap();
    assert_eq!(out.capacity(), out.len());
    // An empty window is a header alone.
    let mut out = Vec::new();
    s.seal(7, 3, 43, 0, |_| unreachable!(), &mut out).unwrap();
    assert_eq!(out, [VERSION, 0, 0, 0, 0]);
    assert_eq!(open(&mut s, 7, 3, 43, &out), Ok(Vec::new()));
}

#[test]
fn no_plaintext_reaches_the_payload() {
    let mut s = sealer();
    let p = seal(&mut s, 7, 3, 42);
    assert!(!p.windows(MARKER.len()).any(|w| w == MARKER));
}

#[test]
fn a_payload_opened_as_another_entry_fails() {
    let mut s = sealer();
    let p = seal(&mut s, 7, 3, 42);
    for (g, t, i) in [(8, 3, 42), (7, 4, 42), (7, 3, 43)] {
        assert_eq!(
            open(&mut s, g, t, i, &p),
            Err(SealError::Auth { segment: 0 })
        );
    }
}

#[test]
fn a_segment_moved_to_another_position_or_database_fails() {
    let mut s = sealer();
    let p = seal(&mut s, 7, 3, 42);
    let seg = segments(&p);
    // The first segment claims the other database.
    let mut q = p.clone();
    q[5..13].copy_from_slice(&20u64.to_be_bytes());
    assert_eq!(
        open(&mut s, 7, 3, 42, &q),
        Err(SealError::Auth { segment: 0 })
    );
    // The two segments swapped.
    let mut moved = p[..5].to_vec();
    moved.extend_from_slice(&p[seg[1].0..seg[1].1]);
    moved.extend_from_slice(&p[seg[0].0..seg[0].1]);
    assert_eq!(
        open(&mut s, 7, 3, 42, &moved),
        Err(SealError::Auth { segment: 0 })
    );
    // A flipped ciphertext bit in the second.
    let mut f = p.clone();
    f[seg[1].0 + 8 + 4 + 4 + 12] ^= 1;
    assert_eq!(
        open(&mut s, 7, 3, 42, &f),
        Err(SealError::Auth { segment: 1 })
    );
}

#[test]
fn a_segment_whose_records_do_not_fill_it_is_malformed() {
    // Sealed by hand under the right key: authentic, but its record count is wrong.
    let mut c = TestCiphers::new(1, [10], SealLog::default());
    let key = log_key(&c.dek(10).unwrap(), 7, 3, 42);
    let mut aead = c.aead(&key);
    let record = |o: u32, b: &[u8]| {
        let mut r = o.to_be_bytes().to_vec();
        r.extend_from_slice(&(b.len() as u32).to_be_bytes());
        r.extend_from_slice(b);
        r
    };
    for (claimed, body) in [
        (2u32, record(0, b"one")),
        (1, record(0, b"one")[..6].to_vec()),
        (1, [record(0, b"one"), vec![0]].concat()),
    ] {
        let mut aad = b"pscale-log".to_vec();
        for v in [7u64, 3, 42, 10] {
            aad.extend_from_slice(&v.to_be_bytes());
        }
        aad.extend_from_slice(&0u32.to_be_bytes());
        let mut ct = body.clone();
        let (nonce, tag) = aead.seal(&aad, &mut ct).unwrap();
        let mut p = vec![VERSION, 0, 0, 0, 1];
        p.extend_from_slice(&10u64.to_be_bytes());
        p.extend_from_slice(&claimed.to_be_bytes());
        p.extend_from_slice(&(ct.len() as u32).to_be_bytes());
        p.extend_from_slice(nonce.as_bytes());
        p.extend_from_slice(&ct);
        p.extend_from_slice(&tag);
        let mut s = Sealer::new(TestCiphers::new(1, [10], SealLog::default()));
        assert_eq!(open(&mut s, 7, 3, 42, &p), Err(SealError::Malformed));
    }
}

/// A database's key serves a run of entries, and is asked of the source for each: a revoked, a
/// replaced and a restored one count at the next entry.
#[test]
fn a_run_of_entries_shares_a_key_until_the_databases_key_changes() {
    let log = SealLog::default();
    let mut s = Sealer::new(TestCiphers::new(1, [10, 20], log.clone()));
    let keys = |log: &SealLog| {
        let keys: std::collections::BTreeSet<_> = log.borrow().keys().map(|k| k.0).collect();
        (keys.len(), log.borrow().len())
    };
    // Two databases, one run, then the next run, another term and another group.
    let kept: Vec<Vec<u8>> = (1024..1034).map(|i| seal(&mut s, 7, 3, i)).collect();
    assert_eq!(keys(&log), (2, 20));
    assert_eq!(s.ciphers_mut().built, 2);
    seal(&mut s, 7, 3, 2048);
    assert_eq!(keys(&log), (4, 22));
    seal(&mut s, 7, 4, 2048);
    assert_eq!(keys(&log), (6, 24));
    seal(&mut s, 8, 4, 2048);
    assert_eq!(keys(&log), (8, 26));
    // Another sealer, and this one after other keys, open what the first run sealed.
    let mut other = Sealer::new(TestCiphers::new(2, [10, 20], SealLog::default()));
    for (i, p) in (1024..).zip(&kept) {
        assert_eq!(open(&mut other, 7, 3, i, p), open(&mut s, 7, 3, i, p));
        assert_eq!(open(&mut s, 7, 3, i, p).unwrap().len(), window().len());
        assert_eq!(
            open(&mut s, 7, 3, i + 1, p),
            Err(SealError::Auth { segment: 0 }),
            "moved"
        );
    }
    let first = s.ciphers_mut().deks[&10].clone();
    s.ciphers_mut().deks.insert(10, first.derive(b"new", &[]));
    assert_eq!(
        open(&mut s, 7, 3, 1024, &kept[0]),
        Err(SealError::Auth { segment: 0 })
    );
    s.ciphers_mut().deks.insert(10, first);
    assert!(open(&mut s, 7, 3, 1024, &kept[0]).is_ok());
    s.ciphers_mut().revoke(10);
    open(&mut s, 7, 3, 1024, &kept[0]).unwrap();
    assert_eq!(s.parked(), [10]);
}

/// Two generations of 1,024 ciphers are kept: no more, and those in use stay.
#[test]
fn ciphers_are_kept_for_the_databases_in_use_and_no_more() {
    let log = SealLog::default();
    let mut s = Sealer::new(TestCiphers::new(1, 0..5000, log.clone()));
    let idle = Rc::strong_count(&log);
    let one = |s: &mut Sealer<TestCiphers>, db: u64| {
        let mut p = Vec::new();
        s.seal(7, 3, 1, 1, |_| (db, b"x"), &mut p).unwrap();
        assert_eq!(open(s, 7, 3, 1, &p).unwrap(), [(db, 0, b"x".to_vec())]);
    };
    for _ in 0..3 {
        (0..1024).for_each(|db| one(&mut s, db));
    }
    assert_eq!(s.ciphers_mut().built, 1024);
    // One database in use beside many that come once: its cipher is built once more at most.
    for db in 1024..5000 {
        one(&mut s, db);
        one(&mut s, 5);
        assert!(Rc::strong_count(&log) - idle <= 2 * 1024);
    }
    assert!(s.ciphers_mut().built <= 5001, "{}", s.ciphers_mut().built);
}

#[test]
fn a_forgotten_key_is_kept_nowhere() {
    let log = SealLog::default();
    let mut s = Sealer::new(TestCiphers::new(1, [10, 20], log.clone()));
    let idle = Rc::strong_count(&log);
    seal(&mut s, 7, 3, 1);
    s.ciphers_mut().revoke(10);
    s.forget(10);
    assert_eq!(Rc::strong_count(&log) - idle, 1);
    // One whose key is gone without it is forgotten when it is next asked for.
    s.ciphers_mut().revoke(20);
    let r = s.seal(7, 3, 2, 1, |_| (20, b"x"), &mut Vec::new());
    assert_eq!(r, Err(SealError::Revoked(20)));
    assert_eq!(Rc::strong_count(&log), idle);
}

#[test]
fn unknown_keys_and_malformed_payloads_are_refused() {
    let mut s = sealer();
    let mut out = vec![1, 2, 3];
    let w: [(u64, &[u8]); 2] = [(10, b"a"), (99, b"b")];
    let r = s.seal(1, 1, 1, w.len(), |o| w[o as usize], &mut out);
    assert_eq!(r, Err(SealError::NoKey(99)));
    assert_eq!(out, vec![1, 2, 3], "nothing left behind");
    assert_eq!(s.has_keys([10, 20].into_iter()), Ok(()));
    assert_eq!(s.has_keys([10, 30].into_iter()), Err(SealError::NoKey(30)));
    let p = seal(&mut s, 7, 3, 42);
    assert_eq!(open(&mut s, 7, 3, 42, &[]), Err(SealError::Malformed));
    let mut v = p.clone();
    v[0] = 9;
    assert_eq!(open(&mut s, 7, 3, 42, &v), Err(SealError::Version(9)),);
    assert_eq!(
        open(&mut s, 7, 3, 42, &p[..p.len() - 1]),
        Err(SealError::Malformed)
    );
    assert_eq!(open(&mut s, 7, 3, 42, &p[..20]), Err(SealError::Malformed));
    let mut extra = p.clone();
    extra.push(0);
    assert_eq!(
        open(&mut s, 7, 3, 42, &extra),
        Err(SealError::Malformed),
        "trailing"
    );
}

#[test]
fn a_segment_of_exactly_its_overhead_is_read_and_its_tag_checked() {
    // No records and no body: the smallest segment, which goes on to authentication.
    let mut p = vec![VERSION, 0, 0, 0, 1];
    p.extend_from_slice(&10u64.to_be_bytes());
    p.extend_from_slice(&[0; 4 + 4 + 12 + 16]);
    let mut s = sealer();
    assert_eq!(
        open(&mut s, 7, 3, 42, &p),
        Err(SealError::Auth { segment: 0 })
    );
}

#[test]
fn a_revoked_databases_segment_is_skipped_and_the_rest_opens() {
    let mut s = sealer();
    let p = seal(&mut s, 7, 3, 42);
    let all = open(&mut s, 7, 3, 42, &p).unwrap();
    assert!(s.parked().is_empty());
    s.ciphers_mut().revoke(20);
    let got = open(&mut s, 7, 3, 42, &p).unwrap();
    let want: Vec<_> = all.iter().filter(|r| r.0 == 10).cloned().collect();
    assert_eq!(got, want, "only database 10's records, as before");
    assert_eq!(s.parked(), [20]);
    // Both revoked: nothing is handed out, both are parked.
    s.ciphers_mut().revoke(10);
    assert_eq!(open(&mut s, 7, 3, 42, &p), Ok(Vec::new()));
    assert_eq!(s.parked(), [10, 20]);
    // An unknown key is not a revoked one: the entry is refused, nothing is skipped.
    s.ciphers_mut().revoked.remove(&10);
    assert_eq!(open(&mut s, 7, 3, 42, &p), Err(SealError::NoKey(10)));
    assert!(s.parked().is_empty());
    s.ciphers_mut().revoked.insert(10);
    // A later failure clears what an earlier open parked.
    assert_eq!(open(&mut s, 7, 3, 42, &[]), Err(SealError::Malformed));
    assert!(s.parked().is_empty());
    // A skipped segment is still checked for shape, if not for its tag.
    assert_eq!(
        open(&mut s, 7, 3, 42, &p[..p.len() - 1]),
        Err(SealError::Malformed)
    );
}
