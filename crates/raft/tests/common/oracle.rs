//! The oracle: the safety properties checked after every event.

use super::*;

impl Cluster {
    /// The safety properties after every event.
    pub fn check(&self) {
        for (id, n) in &self.nodes {
            let Some(r) = n.raft.as_ref() else { continue };
            // Leader completeness: a leader holds every acknowledged entry.
            if r.role() == Role::Leader {
                for (&i, (t, d)) in &self.acked {
                    if self.acked_in[&i] < r.term() && i >= r.first_index() {
                        let e = r.entry(i).unwrap_or_else(|| {
                            panic!("leader {id} of term {} lacks acked index {i}", r.term())
                        });
                        assert_eq!((e.term, &e.data), (*t, d), "leader {id} differs at {i}");
                    }
                }
            }
        }
        // Log matching between every pair of live logs.
        let live: Vec<(&NodeId, &Raft)> = self
            .nodes
            .iter()
            .filter_map(|(id, n)| n.raft.as_ref().map(|r| (id, r)))
            .collect();
        for (a, ra) in &live {
            for (b, rb) in &live {
                if a >= b {
                    continue;
                }
                let hi = ra.last_index().min(rb.last_index());
                // Find the highest index both hold at the same term; all below must agree.
                let mut i = hi;
                while i >= ra.first_index().max(rb.first_index()) && i > 0 {
                    if ra.term_at(i) == rb.term_at(i) {
                        for j in ra.first_index().max(rb.first_index())..=i {
                            assert_eq!(
                                ra.entry(j),
                                rb.entry(j),
                                "log matching broken between {a} and {b} at {j}"
                            );
                        }
                        break;
                    }
                    i -= 1;
                }
            }
        }
    }
}
