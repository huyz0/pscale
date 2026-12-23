//! Transactions of a database that is spread over groups led by three nodes.

#![allow(dead_code)]

use std::time::Duration;

use pscale_raft::NodeId;
use pscale_store::{Limits, Store, Txn};
use pscale_txlog::GroupId;
use pscale_txn::Isolation;
use pscale_txn::{BeginOptions, SPREAD};

use crate::cluster::World;

pub const DB: u64 = SPREAD | 9;
pub const ERROR: Duration = Duration::from_millis(1);

/// A row of a table of the database `db`.
pub fn row(db: u64, table: u64, k: impl AsRef<[u8]>) -> Vec<u8> {
    [&db.to_be_bytes()[..], &[table as u8], k.as_ref()].concat()
}

/// A row of the table that `group` has.
pub fn key(group: GroupId, k: impl AsRef<[u8]>) -> Vec<u8> {
    row(DB, group, k)
}

/// Three nodes and as many groups, each led by another, and who leads them.
pub fn world(seed: u64, groups: u64) -> (World, Vec<NodeId>) {
    begun(World::new(seed, 3, groups))
}

/// Starts the three nodes of `w`, with its settings but for what such databases need.
pub fn begun(mut w: World) -> (World, Vec<NodeId>) {
    let groups = w.groups.len() as u64;
    w.settings.clock_error = Some(ERROR);
    w.settings.txn.snapshot_keep = Duration::from_secs(60);
    w.settings.txn.several_groups = true;
    w.start_all();
    let leaders = (1..=groups).map(|g| w.elect(g)).collect();
    (w, leaders)
}

/// The same, with each of the first three groups led by another node.
pub fn apart(groups: u64) -> (World, Vec<NodeId>) {
    for seed in 0..200 {
        let (w, leaders) = world(seed, groups);
        if (1..3).all(|i| !leaders[..i].contains(&leaders[i])) {
            return (w, leaders);
        }
    }
    panic!("no such seed");
}

/// Begins in the home group of the spread database `db`, which `home` is.
pub fn start_with(home: &Store, db: u64, iso: Isolation, limits: Limits) -> Txn {
    let opts = BeginOptions {
        spread: Some(db),
        ..BeginOptions::new(iso)
    };
    home.begin(opts, limits).unwrap()
}

pub fn start(home: &Store, db: u64, iso: Isolation) -> Txn {
    start_with(home, db, iso, Limits::default())
}

pub fn begin_with(w: &World, node: NodeId, iso: Isolation, limits: Limits) -> Txn {
    start_with(&w.store(node, 1), DB, iso, limits)
}

pub fn begin(w: &World, node: NodeId, iso: Isolation) -> Txn {
    begin_with(w, node, iso, Limits::default())
}
