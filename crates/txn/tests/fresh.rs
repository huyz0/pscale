//! Rows that nobody else can know before their transaction commits: writing them with
//! `Engine::write_fresh` leaves what an ordinary write does.

mod common;

use std::ops::Bound::Unbounded;

use common::H;
use pscale_sim::Entropy;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::LockMode::{NoKeyUpdate, Update};
use pscale_txn::{Commit, RowOp, RowOps, RowsStop, Step, TxnError, TxnId};

/// One of the keys that only the transaction writes.
fn key(rng: &mut Entropy, near: &mut u8) -> Vec<u8> {
    // Often the next one.
    *near = match rng.below(4) {
        0 => rng.below(200) as u8,
        _ => near.wrapping_add(1) % 200,
    };
    format!("p{near:03}").into_bytes()
}

/// The write as it was before there was another: an ordinary one, if there is no value yet.
fn ordinary(h: &mut H, t: TxnId, k: &[u8], v: &[u8]) -> Result<bool, TxnError> {
    if h.e.read_latest(t)?.own(k) {
        return Ok(false);
    }
    h.e.write_derived(t, k, Some(v)).map(|()| true)
}

#[test]
fn they_are_as_ordinary_writes() {
    let (mut found, mut refused, mut undone) = (0, 0, 0);
    for seed in 0..600 {
        let mut rng = Entropy::new(seed);
        let iso = [ReadCommitted, RepeatableRead, Serializable][rng.below(3) as usize];
        let mut two = [H::hermitage(), H::hermitage()].map(|mut h| {
            h.setup(&[(b"a", b"0"), (b"z", b"0")]);
            let t = h.begin(iso);
            (h, t)
        });
        let (mut near, mut marks) = (0, Vec::new());
        for step in 0..rng.below(300) {
            let (k, v) = (key(&mut rng, &mut near), step.to_string().into_bytes());
            let kind = rng.below(20);
            let back = rng.below(3) as usize;
            let view = rng.below(2) == 0;
            let said = two.each_mut().map(|(h, t)| {
                let t = *t;
                match kind {
                    0 => format!("{:?}", h.try_write(t, &k, Some(&v))),
                    1 => format!("{:?}", h.try_write(t, &k, None)),
                    2 => format!("{:?}", h.e.write_derived(t, &k, Some(&v))),
                    3 => format!("{:?}", h.e.insert_unique(t, &k, &v, None)),
                    4 => format!("{:?}", h.try_read(t, &k)),
                    5 => format!("{:?}", h.scan(t)),
                    6 => {
                        let at = h.e.view(t).unwrap();
                        format!("{:?}", h.e.refer(t, at, (&k, None), None, false))
                    }
                    7 => {
                        let at = h.e.view(t).unwrap();
                        let mode = if view { Update } else { NoKeyUpdate };
                        let now = h.e.lock_current(t, at, &k, mode);
                        format!("{:?} {now:?}", h.e.is_as_seen(t, at, &k))
                    }
                    _ => String::new(),
                }
            });
            assert_eq!(said[0], said[1], "seed {seed} step {step}: {kind} {k:?}");
            match kind {
                0..8 => {}
                8 => marks.push(two.each_mut().map(|(h, t)| h.e.savepoint(*t).unwrap())),
                9 if back < marks.len() => {
                    marks.truncate(marks.len() - back);
                    let mark = marks.last().unwrap();
                    for ((h, t), mark) in two.iter_mut().zip(mark) {
                        h.e.rollback_to(*t, *mark).unwrap();
                    }
                    undone += 1;
                }
                _ => {
                    let [(a, t), (b, u)] = &mut two;
                    let mut ops = RowOps::default();
                    ops.push(RowOp::Fresh(&k, &v));
                    let at = a.e.view(*t).unwrap();
                    let new = match a.e.run_rows(*t, at, &ops, (0, 1), None) {
                        (1, RowsStop::Done) => true,
                        (0, RowsStop::Alone) => false,
                        other => panic!("{other:?}"),
                    };
                    assert_eq!(Ok(new), ordinary(b, *u, &k, &v), "seed {seed} step {step}");
                    found += usize::from(new);
                    refused += usize::from(!new);
                }
            }
        }
        let [(a, t), (b, u)] = &mut two;
        assert_eq!(a.scan(*t), b.scan(*u), "seed {seed}");
        if rng.below(4) == 0 {
            a.e.rollback(*t).unwrap();
            b.e.rollback(*u).unwrap();
        } else {
            a.commit(*t);
            b.commit(*u);
        }
        let all = two.each_mut().map(|(h, _)| {
            let t = h.begin(ReadCommitted);
            let mut rows = Vec::new();
            let r = h.e.scan_latest(t, Unbounded, Unbounded, |k, v| {
                rows.push((k.to_vec(), v.to_vec()));
                std::ops::ControlFlow::Continue(())
            });
            assert!(r.is_ok());
            h.commit(t);
            (rows, h.e.memory_bytes())
        });
        assert_eq!(all[0], all[1], "seed {seed}");
    }
    assert!(
        found > 10_000 && refused > 1_000 && undone > 500,
        "{found} {refused} {undone}"
    );
}

#[test]
fn they_are_charged_and_refused_like_others() {
    let mut h = H::with(pscale_txn::Settings {
        max_write_bytes: 1_000,
        ..Default::default()
    });
    let t = h.begin(ReadCommitted);
    let mut n = 0u8;
    let e = loop {
        match h.e.write_fresh(t, &[n], &[0; 67]) {
            Ok(new) => assert!(new),
            Err(e) => break e,
        }
        n += 1;
    };
    // Each is 32 bytes more than its key and its value.
    assert_eq!((n, e), (10, TxnError::WriteSetTooLarge));
    let t = h.begin(ReadCommitted);
    let big = vec![0; (1 << 20) + 1];
    assert_eq!(h.e.write_fresh(t, b"k", &big), Err(TxnError::RowTooLarge));
    let mut opts = pscale_txn::BeginOptions::new(ReadCommitted);
    opts.read_only = true;
    let t = h.begin_opts(opts);
    let r = h.e.write_fresh(t, b"k", b"v");
    assert_eq!(r, Err(TxnError::ReadOnlyTransaction));
}

#[test]
fn who_reads_waits_for_a_commit_on_its_way() {
    for iso in common::LEVELS {
        let mut h = H::hermitage();
        h.setup(&[(b"a", b"0")]);
        let w = h.begin(ReadCommitted);
        for k in [b"p1", b"p3"] {
            assert_eq!(h.e.write_fresh(w, k, b"1"), Ok(true));
        }
        let before = h.begin(iso);
        assert_eq!(h.read(before, b"p1"), None);
        assert!(matches!(h.e.commit(w, &mut h.log), Ok(Commit::Pending(_))));
        let t = h.begin(iso);
        for k in [b"p1", b"p3"] {
            assert_eq!(h.try_read(t, k), Ok(Step::Wait(w)));
            let view = h.e.view(t).unwrap();
            assert!(matches!(h.e.version_at(t, view, k), Ok(Step::Wait(by)) if by == w));
        }
        for k in [&b"a"[..], b"p", b"p2", b"p4"] {
            assert!(matches!(h.try_read(t, k), Ok(Step::Done(_))));
        }
        if iso != ReadCommitted {
            // Its snapshot is from before.
            assert_eq!(h.read(before, b"p1"), None);
        }
        h.e.on_durable(w);
        for k in [b"p1", b"p3"] {
            assert_eq!(h.read(t, k).as_deref(), Some("1"));
        }
    }
}
