//! The quorum append in the simulator: reproducible from a seed, safe under
//! faults against the world's own record of durable writes, and stalled, not
//! wrong, when too few voters remain.

mod common;

use std::time::Duration;

use pscale_sim::scenario::quorum::{Commit, QuorumNode, first_unsafe_commit};
use pscale_sim::{Config, SimTime, World};

const VOTERS: usize = 6;
const NEED: usize = 4;
/// Two voters in each of three AZs, leader (node 0) and its peer in AZ 0.
const AZ: [usize; VOTERS] = [0, 0, 1, 1, 2, 2];

fn world(config: Config, writes: u64) -> World<QuorumNode> {
    let nodes = (0..VOTERS)
        .map(|_| QuorumNode::new(VOTERS, NEED, Duration::from_millis(1), writes))
        .collect();
    World::new(common::tokyo(), AZ.to_vec(), nodes, config)
}

fn run(config: Config, writes: u64) -> World<QuorumNode> {
    let mut w = world(config, writes);
    w.run_until(SimTime::ZERO + Duration::from_secs(1));
    w
}

#[test]
fn one_seed_reproduces_exactly() {
    let (a, b) = (run(Config::new(42), 200), run(Config::new(42), 200));
    assert_eq!(a.trace().hash(), b.trace().hash());
    // Pinned: replaying a seed in another process or build gives this trace.
    // A change that moves it changes every recorded seed; update it on purpose.
    assert_eq!(a.trace().hash(), 0x2EF4_DCFE_FAA3_22E2);
    assert_eq!(a.trace().lines(), b.trace().lines());
    assert_eq!(a.node(0).commits(), b.node(0).commits());
    assert!(a.trace().events() > 2_000);
    let c = run(Config::new(43), 200);
    assert_ne!(a.trace().hash(), c.trace().hash());
}

#[test]
fn healthy_group_commits_every_write_after_a_cross_az_round_trip() {
    let w = run(Config::new(1), 200);
    let commits = w.node(0).commits();
    assert_eq!(commits.len(), 200);
    assert_eq!(first_unsafe_commit(commits, w.durable(), NEED), None);
    // Structure, not a latency claim: the fourth durable copy is in another
    // AZ, so no commit is faster than the fastest cross-AZ round trip in the
    // profile (2 x 540 us, Tokyo az1/az2's floor).
    let fastest = commits
        .iter()
        .map(|c| c.committed.since(c.appended))
        .min()
        .unwrap();
    assert!(fastest >= Duration::from_micros(1080), "{fastest:?}");
}

#[test]
fn losing_an_az_keeps_commits_going() {
    let mut w = world(Config::new(2), 100);
    w.crash(4);
    w.crash(5);
    w.run_until(SimTime::ZERO + Duration::from_secs(1));
    assert_eq!(w.node(0).commits().len(), 100);
    assert_eq!(
        first_unsafe_commit(w.node(0).commits(), w.durable(), NEED),
        None
    );
}

#[test]
fn losing_an_az_plus_one_stalls_writes_rather_than_ack_them() {
    let mut w = world(Config::new(3), 100);
    w.run_until(SimTime::ZERO + Duration::from_millis(20));
    let before = w.node(0).commits().len();
    assert!(before > 0);
    w.partition(&[0], &[3, 4, 5]);
    w.run_until(SimTime::ZERO + Duration::from_secs(1));
    let after = w.node(0).commits().to_vec();
    // Writes appended once the partition is in place cannot reach a quorum.
    let cut_at = SimTime::ZERO + Duration::from_millis(20);
    assert!(
        after.iter().all(|c| c.appended < cut_at),
        "a write committed with three voters"
    );
    assert_eq!(first_unsafe_commit(&after, w.durable(), NEED), None);
    // Healing lets nothing commit retroactively: the appends were sent and
    // cut, and a skeleton does not retransmit. The real txlog does; this
    // shows the cut is total, not leaky.
    w.heal();
    w.run_until(SimTime::ZERO + Duration::from_secs(2));
    assert_eq!(w.node(0).commits().len(), after.len());
}

#[test]
fn a_quorum_rule_off_by_one_is_caught_by_the_oracle() {
    // The oracle's own test: a leader that commits on three copies must be
    // reported, or a passing seed sweep means nothing.
    let nodes = (0..VOTERS)
        .map(|_| QuorumNode::new(VOTERS, NEED - 1, Duration::from_millis(1), 50))
        .collect();
    let mut w = World::new(common::tokyo(), AZ.to_vec(), nodes, Config::new(4));
    // With AZ+1 down only three copies can exist, so the wrong rule acks
    // with three. With every voter up it is usually saved by timing: the
    // fourth copy is durable before the third ack comes back.
    for n in [3, 4, 5] {
        w.crash(n);
    }
    w.run_until(SimTime::ZERO + Duration::from_secs(1));
    assert!(first_unsafe_commit(w.node(0).commits(), w.durable(), NEED).is_some());
}

/// NFR-C1 asks for at least 100 seeds per CI run.
#[test]
fn seed_sweep_with_loss_duplication_and_partitions_never_acks_unsafely() {
    for seed in 0..200u64 {
        let mut config = Config::new(seed);
        config.loss = 0.02;
        config.duplicate = 0.02;
        let mut w = world(config, 60);
        // A seeded fault schedule: partition a seeded set of followers for a
        // while, then heal.
        let mut faults = pscale_sim::Entropy::new(seed ^ 0xFA17);
        let cut: Vec<usize> = (1..VOTERS).filter(|_| faults.chance(0.4)).collect();
        let from = Duration::from_micros(faults.below(40_000));
        w.run_until(SimTime::ZERO + from);
        w.partition(&[0], &cut);
        w.run_until(SimTime::ZERO + from + Duration::from_millis(15));
        w.heal();
        w.run_until(SimTime::ZERO + Duration::from_millis(200));
        let commits: &[Commit] = w.node(0).commits();
        assert_eq!(
            first_unsafe_commit(commits, w.durable(), NEED),
            None,
            "seed {seed}: replay with Config::new({seed})"
        );
    }
}
