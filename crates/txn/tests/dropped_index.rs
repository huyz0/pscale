//! An index dropped while SERIALIZABLE transactions read it and others write its table: those that
//! commit read what they would have in some order one after another.

mod common;

use std::ops::Bound::{Excluded, Included};
use std::ops::ControlFlow;

use common::{H, VecLog};
use pscale_sim::Entropy;
use pscale_sst::KeyRange;
use pscale_txn::Isolation::{ReadCommitted, Serializable};
use pscale_txn::{BeginOptions, Commit, Settings, Sought, Step, TxnError, TxnId};

/// The keys of `index` of the table begin so; 0 is its rows.
fn prefix(index: u32) -> Vec<u8> {
    [
        &1u64.to_be_bytes()[..],
        &7u32.to_be_bytes(),
        &index.to_be_bytes(),
    ]
    .concat()
}

fn row(a: u8) -> Vec<u8> {
    [&prefix(0)[..], &[1, a]].concat()
}

fn entry(b: u8, a: u8) -> Vec<u8> {
    [&prefix(3)[..], &[1, b, 1, a]].concat()
}

/// What a transaction did: `None` wrote a row, `Some` read those of a `b`.
type Did = (u8, Option<Vec<u8>>);

struct One {
    id: TxnId,
    /// It began, and planned, before the drop.
    from_before: bool,
    did: Vec<Did>,
}

/// Whether the drop is under way.
#[derive(Clone, Copy, PartialEq)]
enum Drop {
    Not,
    Open(TxnId),
    Done,
}

/// The `a` of each row of `b`, by the index or through all rows.
fn read(h: &mut H, id: TxnId, b: u8, by_index: bool) -> Result<Vec<u8>, TxnError> {
    let (start, end) = match by_index {
        true => (entry(b, 0), entry(b, 255)),
        false => (row(0), row(255)),
    };
    let mut out = Vec::new();
    let step = h.e.scan(id, Included(&start), Excluded(&end), |k, v| {
        if by_index || v == [b] {
            out.push(*k.last().unwrap());
        }
        ControlFlow::Continue(())
    })?;
    assert!(matches!(step, Step::Done(_)));
    Ok(out)
}

/// Whether these transactions read what they did in some order.
fn is_serial(left: &mut Vec<Vec<Did>>, rows: &mut Vec<(u8, u8)>) -> bool {
    (0..left.len()).any(|i| {
        let t = left.remove(i);
        let had = rows.len();
        let fits = t.iter().enumerate().all(|(n, (x, got))| match got {
            None => {
                // The row's own `a` says who wrote it.
                let a = t[..n].iter().filter(|d| d.1.is_none()).count() as u8;
                rows.push((*x >> 4, (*x & 15) * 4 + a));
                true
            }
            Some(got) => {
                let mut now: Vec<u8> = rows.iter().filter(|r| r.0 == *x).map(|r| r.1).collect();
                now.sort_unstable();
                now == *got
            }
        });
        let ok = fits && is_serial(left, rows);
        rows.truncate(had);
        left.insert(i, t);
        ok
    }) || left.is_empty()
}

/// Drops the index after the write of its catalog row.
fn drop_index(h: &mut H, id: TxnId, spread: bool) -> Result<(), TxnError> {
    h.e.write_derived(id, b"catalog", None)?;
    match spread {
        true => h.e.write_derived(id, &prefix(3), Some(&[])),
        false => h.e.drop_index(id, &prefix(3), &prefix(0)),
    }
}

fn commit(h: &mut H, id: TxnId) -> Result<(), TxnError> {
    if let Commit::Pending(_) = h.e.commit(id, &mut VecLog::default())? {
        h.e.on_durable(id);
    }
    Ok(())
}

fn is_over(e: &TxnError) -> bool {
    matches!(e, TxnError::SerializationFailure)
}

/// One run; how many of the transactions that wrote or read committed.
fn run(seed: u64, spread: bool) -> usize {
    let mut r = Entropy::new(seed);
    let mut h = H::with(Settings::default());
    let level = |iso| BeginOptions {
        spread: spread.then_some(1),
        ..BeginOptions::new(iso)
    };
    let mut open: Vec<One> = Vec::new();
    let mut done: Vec<Vec<Did>> = Vec::new();
    let mut state = Drop::Not;
    let mut begun = 0;
    for _ in 0..40 {
        if open.len() < 4 && begun < 6 && r.below(3) == 0 {
            open.push(One {
                id: h.begin_opts(level(Serializable)),
                from_before: state != Drop::Done,
                did: Vec::new(),
            });
            begun += 1;
            // Its number is the first of its rows' `a`, and it has its snapshot.
            let t = open.last_mut().unwrap();
            t.did.push((begun as u8, Some(Vec::new())));
            h.e.view(t.id).unwrap();
        }
        match (state, r.below(6)) {
            (Drop::Not, 0) => {
                // Who writes the table keeps it locked. One of the others drops the index, or
                // somebody at a lower level.
                let writes = |t: &One| t.did.iter().any(|d| d.1.is_none());
                let own = r.below(1 + open.len() as u64) as usize;
                let id = open.get(own).map(|t| t.id);
                if !open.iter().any(|t| Some(t.id) != id && writes(t)) {
                    let id = id.unwrap_or_else(|| h.begin_opts(level(ReadCommitted)));
                    let mut dropped = Ok(());
                    if r.below(3) == 0 {
                        // It drops the index once more, or somebody else does while it is open.
                        dropped = h.e.savepoint(id).and_then(|undone| {
                            drop_index(&mut h, id, spread)?;
                            h.e.rollback_to(id, undone)
                        });
                    }
                    let own = dropped.is_ok() && r.below(2) == 0;
                    let id = match own || open.iter().any(|t| t.id == id) {
                        true => id,
                        false => h.begin_opts(level(ReadCommitted)),
                    };
                    dropped = dropped.and_then(|()| drop_index(&mut h, id, spread));
                    state = Drop::Open(id);
                    if let Err(e) = dropped {
                        assert!(is_over(&e), "{e:?}");
                        h.e.rollback(id).unwrap();
                        open.retain(|t| t.id != id);
                        state = Drop::Not;
                    }
                }
            }
            (Drop::Open(id), 0) if open.iter().all(|t| t.id != id) => {
                state = match r.below(4) {
                    0 => h.e.rollback(id).map(|()| Drop::Not),
                    _ => commit(&mut h, id).map(|()| Drop::Done),
                }
                .unwrap();
            }
            _ => {}
        }
        if open.is_empty() {
            continue;
        }
        let i = r.below(open.len() as u64) as usize;
        let t = &mut open[i];
        let b = r.below(2) as u8;
        let ended = match r.below(5) {
            0 | 1 => {
                // A statement of before the drop may still read by the index.
                let by_index = t.from_before
                    && state != Drop::Open(t.id)
                    && (state != Drop::Done || r.below(2) == 0);
                match read(&mut h, t.id, b, by_index) {
                    Ok(rows) => {
                        t.did.push((b, Some(rows)));
                        false
                    }
                    Err(e) => {
                        assert!(is_over(&e), "{e:?}");
                        true
                    }
                }
            }
            2 | 3 if !matches!(state, Drop::Open(by) if by != t.id) => {
                let wrote = t.did.iter().filter(|d| d.1.is_none()).count() as u8;
                let a = t.did[0].0 * 4 + wrote;
                if wrote == 4 {
                    continue;
                }
                let mut all = h.try_write(t.id, &row(a), Some(&[b])).map(|_| ());
                if state == Drop::Not {
                    all = all.and_then(|()| h.e.write_derived(t.id, &entry(b, a), Some(&[])));
                }
                t.did.push((b << 4 | t.did[0].0, None));
                all.inspect_err(|e| assert!(is_over(e), "{e:?}")).is_err()
            }
            4 => {
                let t = open.remove(i);
                match commit(&mut h, t.id) {
                    Ok(()) => {
                        done.push(t.did[1..].to_vec());
                        if state == Drop::Open(t.id) {
                            state = Drop::Done;
                        }
                    }
                    Err(e) => {
                        assert!(is_over(&e), "{e:?}");
                        if state == Drop::Open(t.id) {
                            state = Drop::Not;
                        }
                    }
                }
                continue;
            }
            _ => false,
        };
        if ended {
            let t = open.remove(i);
            h.e.rollback(t.id).unwrap();
            if state == Drop::Open(t.id) {
                state = Drop::Not;
            }
        }
    }
    assert!(
        is_serial(&mut done, &mut Vec::new()),
        "{seed} {spread}: {done:?}"
    );
    done.iter().filter(|t| !t.is_empty()).count()
}

#[test]
fn who_commits_beside_a_dropped_index_is_in_some_order() {
    for spread in [false, true] {
        let all: usize = (0..2_000).map(|seed| run(seed, spread)).sum();
        // Most do.
        assert!(all > 4_000, "{spread}: {all}");
    }
}

/// Who read the dropped index has read all rows, also if a search for some words had the same range.
#[test]
fn a_search_over_the_rows_is_less_than_what_a_drop_leaves() {
    for search in [false, true] {
        let mut h = H::with(Settings::default());
        let [t, u, d] = [Serializable, Serializable, ReadCommitted].map(|iso| h.begin(iso));
        let views = [t, u].map(|id| h.e.view(id).unwrap());
        assert_eq!(read(&mut h, t, 1, true), Ok(vec![]));
        if search {
            let rows = KeyRange {
                start: prefix(0),
                end: Some(prefix(1)),
            };
            let none = Sought::new(9, 1, |_| false);
            h.e.read_index(t, views[0], &rows, Some(&none)).unwrap();
        }
        h.e.read_at(u, views[1], b"9").unwrap();
        drop_index(&mut h, d, false).unwrap();
        commit(&mut h, d).unwrap();
        // It knows no index any more, so no entry of one meets what `t` read.
        h.write(u, &row(5), &[1]);
        commit(&mut h, u).unwrap();
        let done = h.try_write(t, b"9", Some(b"x"));
        let done = done.and_then(|_| commit(&mut h, t));
        assert_eq!(done, Err(TxnError::SerializationFailure), "{search}");
    }
}
