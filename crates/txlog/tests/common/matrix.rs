//! The fault matrix's driver, shared by the fault tests and the planted failures.

use std::collections::BTreeSet;
use std::time::Duration;

use pscale_raft::Role;
use pscale_sim::{Config, Entropy, NodeId, World};
use pscale_txlog::Settings;

use super::cluster::{AZ, GROUP, Shared, TxNode, check_end, world};
use super::invariants::advance;

pub fn tokyo() -> pscale_sim::Profile {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../profiles/aws-ap-northeast-1.toml"
    ))
    .expect("the profile");
    pscale_sim::Profile::parse(&text).expect("a valid profile")
}

/// A client's pace: a leader's 120 records spread over the ten seconds of faults.
const CLIENT_EVERY: Duration = Duration::from_millis(80);

/// Which faults a run injects.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plan {
    /// Probability a message is lost.
    pub loss: f64,
    /// Probability a message arrives twice.
    pub duplicate: f64,
    /// Random one-way and two-way link cuts, healed at random.
    pub partitions: bool,
    /// One node at a time crashes and restarts, losing unsynced writes.
    pub crashes: bool,
    /// A whole AZ is lost for good, three seconds in.
    pub lose_az: bool,
    /// With it, one more node: AZ+1, healed only by recovery.
    pub lose_one_more: bool,
    /// The leader is cut off for three seconds, then returns.
    pub old_leader: bool,
    /// Two nodes are cut off together for four seconds, then return: a minority that must
    /// not recover the group on its own.
    pub isolate_pair: bool,
    /// Two seconds in, the leader changes the voters to five; AZ+1 is lost the moment the
    /// record is joint (1, the joint entry not yet committed) or new (2, the leaving entry
    /// not yet committed).
    pub change_window: u8,
    /// Each client submits four records at a time, so windows interleave databases.
    pub bursts: bool,
    /// Every node drops what it applied, but for the little `Settings::retained_bytes` keeps.
    pub purge: bool,
}

pub fn settings() -> Settings {
    let mut s = Settings::new();
    // Recover after 3 s without a leader; gather 200 ms; resend every 300 ms.
    s.recover_after_ticks = 300;
    s
}

pub fn leader(w: &World<TxNode>) -> Option<NodeId> {
    (0..6).find(|&n| {
        !w.is_down(n)
            && w.node(n)
                .node
                .as_ref()
                .and_then(|x| x.raft(GROUP))
                .is_some_and(|r| r.role() == Role::Leader)
    })
}

/// Starts a change from six voters to five on leader `l` and loses AZ+1 inside `window`.
fn lose_during_change(
    w: &mut World<TxNode>,
    shared: &Shared,
    rng: &mut Entropy,
    lost: &mut BTreeSet<NodeId>,
    l: NodeId,
    window: u8,
) {
    let out = (l + 1 + rng.below(5) as NodeId) % 6;
    let voters = (0..6).filter(|&n| n != out).map(|n| n as u64 + 1).collect();
    w.node_mut(l).change = Some(voters);
    let config = w.node(l).shared.config.clone();
    let deadline = w.now() + Duration::from_secs(3);
    let mut hit = false;
    while w.now() < deadline {
        let until = w.now() + Duration::from_millis(1);
        advance(w, shared, lost, until);
        let c = config.borrow();
        let joint = !c.record.outgoing.is_empty();
        if (window == 1 && joint) || (window == 2 && !joint && c.version >= 3) {
            hit = true;
            break;
        }
    }
    assert!(hit, "the change reached window {window}");
    let az = rng.below(3) as usize;
    lost.extend((0..6).filter(|&n| AZ[n] == az));
    let rest: Vec<NodeId> = (0..6).filter(|n| !lost.contains(n)).collect();
    lost.insert(rest[rng.below(rest.len() as u64) as usize]);
    for &n in lost.iter() {
        if !w.is_down(n) {
            w.crash(n);
        }
    }
}

/// Runs `plan` under `seed` and checks the oracle; returns the shared state for more checks.
pub fn run(seed: u64, plan: Plan, settings: Settings) -> Shared {
    run_with(seed, plan, settings, |_| {}).1
}

/// [`run`], with `install` setting up the fresh world (an application on each node), and
/// the world returned for the caller's own checks.
pub fn run_with(
    seed: u64,
    plan: Plan,
    settings: Settings,
    install: impl FnOnce(&mut World<TxNode>),
) -> (World<TxNode>, Shared) {
    let mut config = Config::new(seed);
    config.loss = plan.loss;
    config.duplicate = plan.duplicate;
    let (mut w, shared) = world(tokyo(), config, settings, 120, CLIENT_EVERY);
    if plan.bursts {
        for n in 0..6 {
            w.node_mut(n).burst = 4;
        }
    }
    for n in 0..6 {
        w.node_mut(n).purges = plan.purge;
    }
    install(&mut w);
    let mut rng = Entropy::new(seed ^ 0x5eed);
    let step = Duration::from_millis(100);
    let mut lost: BTreeSet<NodeId> = BTreeSet::new();
    let mut crashed: Vec<(NodeId, u32)> = Vec::new();
    let mut leader_cut: Option<(NodeId, u32)> = None;
    for t in 0..100u32 {
        let until = w.now() + step;
        advance(&mut w, &shared, &lost, until);
        if plan.partitions {
            if rng.chance(0.06) {
                let a = rng.below(6) as NodeId;
                let b = rng.below(6) as NodeId;
                if a != b {
                    w.cut(a, b);
                    if rng.chance(0.5) {
                        w.cut(b, a);
                    }
                }
            }
            if rng.chance(0.1) {
                w.heal();
            }
        }
        if plan.crashes {
            crashed.retain(|&(n, at)| {
                if t >= at {
                    w.restart(n, |a, r| a.reboot(r));
                    false
                } else {
                    true
                }
            });
            if crashed.is_empty() && rng.chance(0.08) {
                let n = rng.below(6) as NodeId;
                if !lost.contains(&n) && !w.is_down(n) {
                    w.crash(n);
                    crashed.push((n, t + 3 + rng.below(15) as u32));
                }
            }
        }
        if plan.old_leader
            && t == 20
            && let Some(l) = leader(&w)
        {
            let others: Vec<NodeId> = (0..6).filter(|&n| n != l).collect();
            w.partition(&[l], &others);
            leader_cut = Some((l, t + 30));
        }
        if plan.change_window > 0
            && t == 20
            && let Some(l) = leader(&w)
        {
            lose_during_change(&mut w, &shared, &mut rng, &mut lost, l, plan.change_window);
        }
        if plan.isolate_pair && t == 20 {
            let a = rng.below(6) as NodeId;
            let b = (a + 1 + rng.below(5) as NodeId) % 6;
            let others: Vec<NodeId> = (0..6).filter(|&n| n != a && n != b).collect();
            w.partition(&[a, b], &others);
            leader_cut = Some((a, t + 40));
        }
        if let Some((_, at)) = leader_cut
            && t == at
        {
            w.heal();
            leader_cut = None;
        }
        if plan.lose_az && t == 30 {
            let az = rng.below(3) as usize;
            for n in (0..6).filter(|&n| AZ[n] == az) {
                lost.insert(n);
            }
            if plan.lose_one_more {
                let rest: Vec<NodeId> = (0..6).filter(|n| !lost.contains(n)).collect();
                lost.insert(rest[rng.below(rest.len() as u64) as usize]);
            }
            for &n in &lost {
                if !w.is_down(n) {
                    w.crash(n);
                }
            }
            crashed.retain(|(n, _)| !lost.contains(n));
        }
    }
    // Quiet: heal, bring back every node not lost, let everything settle.
    w.heal();
    for (n, _) in crashed.drain(..) {
        w.restart(n, |a, r| a.reboot(r));
    }
    let until = w.now() + Duration::from_secs(30);
    advance(&mut w, &shared, &lost, until);
    check_end(&w, &shared);
    let o = shared.oracle.borrow();
    assert!(
        !o.acked.is_empty(),
        "seed {seed} {plan:?}: nothing was acknowledged"
    );
    drop(o);
    (w, shared)
}
