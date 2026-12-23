//! Any number of nodes driven by hand.

use super::solo::{G, N, Rec, settle};
use pscale_raft::Role;

/// Every message arrives, but for those to and from the nodes at `cut`.
pub fn route(ns: &mut [(N, Rec)], cut: &[usize]) {
    for _ in 0..50 {
        let mut moved = false;
        for i in 0..ns.len() {
            settle(&mut ns[i].0, &mut ns[i].1);
            for (to, batch) in std::mem::take(&mut ns[i].1.sent) {
                let j = (to - 1) as usize;
                if cut.contains(&i) || cut.contains(&j) {
                    continue;
                }
                moved = true;
                let (n, h) = &mut ns[j];
                n.receive(h, batch);
            }
        }
        if !moved {
            return;
        }
    }
}

/// The place of the leader that they elect, which takes writes.
pub fn lead(ns: &mut [(N, Rec)], cut: &[usize]) -> usize {
    for _ in 0..5_000 {
        for (n, h) in ns.iter_mut() {
            n.tick(h);
        }
        route(ns, cut);
        let l = (0..ns.len())
            .filter(|i| !cut.contains(i))
            .find(|&i| ns[i].0.raft(G).unwrap().role() == Role::Leader);
        if let Some(l) = l {
            // Past the new leader's lease, so it takes writes.
            for _ in 0..200 {
                for (n, h) in ns.iter_mut() {
                    n.tick(h);
                }
                route(ns, cut);
            }
            return l;
        }
    }
    panic!("no leader");
}
