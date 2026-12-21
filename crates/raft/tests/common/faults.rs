//! Partitions and reads the sweep injects.

use super::*;

impl Cluster {
    /// A random split: `pick` alone, a random side, or a one-way cut.
    pub(super) fn partition(&mut self, ids: &[NodeId], pick: NodeId) {
        let side: BTreeSet<NodeId> = match self.rng.below(3) {
            0 => std::iter::once(pick).collect(),
            _ => ids
                .iter()
                .copied()
                .filter(|&x| x == pick || self.rng.chance(0.4))
                .collect(),
        };
        let one_way = self.rng.chance(0.25);
        for &a in &side {
            for &b in ids {
                if !side.contains(&b) {
                    self.cut.insert((a, b));
                    if !one_way {
                        self.cut.insert((b, a));
                    }
                }
            }
        }
    }

    /// A lease read or a ReadIndex on `pick`, if it thinks it leads; whatever it serves is
    /// checked against what was acknowledged before it was asked.
    pub fn read(&mut self, pick: NodeId) {
        let floor = self.acked.keys().next_back().copied().unwrap_or(0);
        let id = self.events;
        let lease = self.rng.chance(0.5);
        let Some(r) = self.nodes.get_mut(&pick).unwrap().raft.as_mut() else {
            return;
        };
        let ok = if lease {
            r.read_lease(id).is_ok()
        } else {
            r.read_index(id).is_ok()
        };
        if ok {
            self.read_floor.insert((pick, id), floor);
        }
    }
}
