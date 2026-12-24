//! The set of a bucket's indexes: its edits, and its bytes.

#[path = "../common/mod.rs"]
mod common;

mod bytes;
mod edits;
mod model;

use std::collections::BTreeMap;

use common::TestKeys;
use proptest::prelude::*;
use pscale_crypto::MacKey;
use pscale_search::pack::{MAX_PACK, Placed};
use pscale_search::set::{MAX_BYTES, MAX_SEGMENTS, Merge, Unusable, Why};
use pscale_search::{Error, IndexSet, PackRef, Region, Seal, Segment, State};
use pscale_sst::bound::{Bound, Role};
use pscale_sst::codec::put_varint;

type Key = (u64, u64);

const A: Key = (1, 10);
const B: Key = (1, 11);
const C: Key = (2, 10);

fn mac() -> MacKey {
    MacKey::from_slice(&[3; 32])
}

/// The `n`-th segment of a made-up fold.
fn segment(n: u64) -> Segment {
    Segment {
        at: Placed {
            pack: PackRef::new(7, u128::from(n / 4), 1, 0),
            key_version: 1,
            region: Region {
                offset: n % 4 * 1_000,
                len: 900,
                table: 40,
                paged: n % 3,
            },
        },
        heap: n,
    }
}

/// What the first build of an index sealed over a stretch of the log.
fn seal(from: u64, to: u64, segments: &[u64]) -> Seal {
    Seal {
        build: 1,
        log: 0,
        from,
        to,
        segments: segments.iter().map(|n| segment(*n)).collect(),
        horizon: from,
        merge: None,
    }
}

fn merge(sources: &[(PackRef, u64)], merged: Segment, horizon: u64) -> Merge {
    Merge {
        sources: sources.to_vec(),
        merged,
        horizon,
    }
}

/// The seals of a fold, each under its index's build.
fn seals<const N: usize>(set: &IndexSet, of: [(Key, Seal); N]) -> BTreeMap<Key, Seal> {
    let mut seals = BTreeMap::from(of);
    for (key, seal) in &mut seals {
        seal.build = set.get(*key).map_or(0, |i| i.build);
        seal.log = set.log();
    }
    seals
}

/// A fold that takes every seal.
fn fold<const N: usize>(set: &mut IndexSet, to: u64, of: [(Key, Seal); N]) {
    let seals = seals(set, of);
    assert_eq!(set.fold(to, seals).unwrap(), []);
}

fn catch_up(set: &mut IndexSet, key: Key, mut seal: Seal) -> pscale_search::Result<()> {
    seal.build = set.get(key).unwrap().build;
    seal.log = set.log();
    set.catch_up(key, seal)
}

fn numbers(set: &IndexSet, key: Key) -> Vec<u64> {
    let index = set.get(key).unwrap();
    index.segments.iter().map(|s| s.heap).collect()
}

/// A set after a fold at 10, with these indexes ready since then.
fn ready(keys: &[Key]) -> IndexSet {
    let mut set = IndexSet::new(7, 10);
    for &key in keys {
        let build = set.create(key, b"1", 5, 10).unwrap();
        set.complete(key, build, Vec::new()).unwrap();
    }
    set
}

/// An edit that fails changes nothing.
fn refused(set: &mut IndexSet, edit: impl FnOnce(&mut IndexSet) -> pscale_search::Result<()>) {
    let before = set.clone();
    let got = edit(set);
    assert!(
        matches!(
            got,
            Err(Error::Stale(_) | Error::Internal(_) | Error::TooLarge(_))
        ),
        "{got:?}"
    );
    assert_eq!(*set, before);
}
