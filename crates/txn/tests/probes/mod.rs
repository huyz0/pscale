//! Probes carried by hand.

use pscale_txn::{Probe, Seek};

use crate::groups::*;

/// The probes sent since the last call.
pub fn sent(s: &mut Groups) -> Vec<Probe> {
    let reps = s.g.iter_mut().flat_map(|t| &mut t.reps);
    reps.flat_map(|r| r.take_probes()).collect()
}

/// Gives everyone `p`; what they send then.
pub fn give(s: &mut Groups, p: &Probe) -> Vec<Probe> {
    let reps = s.g.iter_mut().flat_map(|t| &mut t.reps);
    reps.for_each(|r| r.receive_probe(p.clone()));
    sent(s)
}

/// Carries `now` and what follows, but the yeses; those.
pub fn all_but_yes(s: &mut Groups, mut now: Vec<Probe>) -> Vec<Probe> {
    let mut yes = vec![];
    while let Some(p) = now.pop() {
        if matches!(p.seek, Seek::Granted(_)) {
            yes.push(p);
        } else {
            now.extend(give(s, &p));
        }
    }
    yes
}
