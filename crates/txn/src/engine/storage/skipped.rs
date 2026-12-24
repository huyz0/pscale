//! What the engine knows of commits and prepares that this node skipped, or that its log never had.

use super::tests::{engine, settings};
use super::*;
use crate::{Branch, Outcome};
use pscale_sst::KeyRange;

/// A node whose log begins after a prepare has its writes in files; one that has the prepare's
/// entry has the prepare, or its log is wrong.
#[test]
fn an_outcome_of_a_prepare_before_the_log_begins_is_let_by() {
    let resolve = |prepared_at| {
        let mut e = engine(settings());
        e.log_from(10);
        let o = Outcome {
            branch: Branch {
                group: 1,
                term: 1,
                id: 1,
            },
            db: 1,
            prepared_at,
            commit_ts: Some(Timestamp::from_u64(5)),
            others: vec![],
            keep_from: 0,
        };
        e.resolve(o, 12).is_ok()
    };
    assert_eq!([9, 10, 11].map(resolve), [true, false, false]);
}

/// What a node skipped is needed from the log only past what the files hold.
#[test]
fn skipped_entries_that_files_hold_are_let_go() {
    let mut e = engine(settings());
    e.park(1, 4);
    e.park(1, 9);
    let mut i = Installed {
        bucket: 1,
        freeze_index: 6,
        folds: Vec::new(),
        floor: Timestamp::ZERO,
        settled: 6,
        purge: 0,
        needs: u64::MAX,
    };
    e.installed(&i, 10);
    assert_eq!(e.data.bucket(1).unwrap().parked, Some((7, 9)));
    i.freeze_index = 9;
    e.installed(&i, 11);
    assert_eq!(e.data.bucket(1).unwrap().parked, None);
}

/// The outcome of a skipped prepare is a commit that files must come to hold; an abort is none.
#[test]
fn a_skipped_prepare_that_aborted_holds_no_log() {
    let needed = |commit_ts: Option<Timestamp>| {
        let mut e = engine(settings());
        e.log_from(1);
        e.park(1, 4);
        e.freeze(1, 5, 1, 0);
        let o = Outcome {
            branch: Branch {
                group: 1,
                term: 1,
                id: 1,
            },
            db: 1,
            prepared_at: 4,
            commit_ts,
            others: vec![],
            keep_from: 0,
        };
        e.resolve(o, 6).unwrap();
        let i = Installed {
            bucket: 1,
            freeze_index: 5,
            folds: Vec::new(),
            floor: Timestamp::ZERO,
            settled: 5,
            purge: 0,
            needs: u64::MAX,
        };
        e.installed(&i, 7);
        e.log_needed_from()
    };
    assert_eq!(needed(None), 7);
    assert_eq!(needed(Some(Timestamp::from_u64(4))), 4);
}

/// Memory that lacks a commit is not whole for an index: a tap there ends, and none is given until
/// files hold what was skipped.
#[test]
fn a_node_that_skipped_a_commit_gives_no_tap() {
    let mut e = engine(settings());
    e.show(1, None);
    let tap = |e: &mut Engine| e.tap(KeyRange::all(), 0, usize::MAX);
    let mut before = tap(&mut e).unwrap();
    assert!(e.copy(&mut before));
    e.park(1, 4);
    assert_eq!(before.take().err(), Some(Untapped::Skipped));
    assert_eq!(tap(&mut e).unwrap_err(), Untapped::Skipped);
    e.installed(
        &Installed {
            bucket: 1,
            freeze_index: 5,
            folds: Vec::new(),
            floor: Timestamp::ZERO,
            settled: 5,
            purge: 0,
            needs: u64::MAX,
        },
        6,
    );
    assert!(tap(&mut e).is_ok());
}
