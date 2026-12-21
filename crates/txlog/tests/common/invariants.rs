//! The model's lost-commit invariants (`model/TxlogRecovery.tla`), checked on the simulated
//! state after every event of a run.

use std::collections::BTreeSet;

use pscale_raft::{Index, Raft, Role, Term};
use pscale_sim::{NodeId, SimTime, World};

use super::cluster::{GROUP, Shared, TxNode, dump};

/// Whether entry (`index`, `term`) is in `r`'s log: held with that term, or purged (folded).
fn in_log(r: &Raft, index: Index, term: Term, durable: bool) -> bool {
    if index < r.first_index() {
        return true;
    }
    (!durable || index <= r.stable_index()) && r.term_at(index) == Some(term)
}

/// `AckSurvives`: every acknowledged entry is durable on a node not `lost` that is a voter of
/// the config record. The model's recovery CASes the record and installs it on the survivors
/// in one step; here a survivor between the two still has its old epoch, so it counts by its
/// durable log, which the install then replaces with the chosen log: an install that drops
/// the entry fails the check on that event. `LeaderComplete`: a live leader of the record's
/// epoch holds every acknowledged entry of an earlier term.
pub fn check_step(w: &World<TxNode>, shared: &Shared, lost: &BTreeSet<NodeId>) {
    let oracle = shared.oracle.borrow();
    if oracle.acked_at.is_empty() {
        return;
    }
    let config = shared.config.borrow();
    let record = &config.record;
    let raft = |n: NodeId| w.node(n).node.as_ref().and_then(|x| x.raft(GROUP));
    let keepers: Vec<&Raft> = (0..6)
        .filter(|n| !lost.contains(n) && record.voters.contains(&(*n as u64 + 1)))
        .filter_map(raft)
        .collect();
    for (&index, &term) in &oracle.acked_at {
        assert!(
            keepers.iter().any(|r| in_log(r, index, term, true)),
            "AckSurvives: entry {index} of term {term} durable on no voter at {}\n{}",
            w.now(),
            dump(w, shared)
        );
    }
    for n in (0..6).filter(|&n| !w.is_down(n)) {
        let Some(r) = raft(n) else { continue };
        if r.role() != Role::Leader || r.epoch() != record.epoch {
            continue;
        }
        for (&index, &term) in oracle.acked_at.iter().filter(|(_, t)| **t < r.term()) {
            assert!(
                in_log(r, index, term, false),
                "LeaderComplete: leader {} of term {} lacks entry {index} of term {term}\n{}",
                n + 1,
                r.term(),
                dump(w, shared)
            );
        }
    }
}

/// Runs `w` to `until`, checking the invariants after every event.
pub fn advance(w: &mut World<TxNode>, shared: &Shared, lost: &BTreeSet<NodeId>, until: SimTime) {
    w.run_until_checked(until, |w| check_step(w, shared, lost));
}
