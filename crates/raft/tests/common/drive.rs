//! Driving a cluster to quiet: delivering, making writes durable, ticking, electing.

use super::*;

pub fn set(v: &[u64]) -> BTreeSet<u64> {
    v.iter().copied().collect()
}

/// Delivers messages until none is left, without making any write durable.
pub fn deliver_only(c: &mut Cluster) {
    for _ in 0..100 {
        c.flush_ready();
        if c.net.is_empty() {
            return;
        }
        while !c.net.is_empty() {
            c.deliver(0);
        }
    }
}

impl Cluster {
    pub fn deliver_all(&mut self) {
        while !self.net.is_empty() {
            self.deliver(0);
            self.flush_ready();
        }
    }

    /// Makes every pending write durable and delivers every message, until quiet.
    pub fn quiesce(&mut self) {
        for _ in 0..1000 {
            self.flush_ready();
            let mut any = false;
            let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
            for id in ids {
                while self.durable(id) {
                    any = true;
                }
            }
            self.flush_ready();
            while !self.net.is_empty() {
                any = true;
                self.deliver(0);
                self.flush_ready();
            }
            if !any {
                return;
            }
        }
    }

    pub fn tick_all(&mut self, n: usize) {
        for _ in 0..n {
            let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
            for id in ids {
                if let Some(r) = self.nodes.get_mut(&id).unwrap().raft.as_mut() {
                    r.tick();
                }
            }
            self.tick_recoverers();
            self.quiesce();
        }
    }

    /// Ticks until some node leads.
    pub fn elect(&mut self) -> NodeId {
        for _ in 0..500 {
            if let Some(l) = self.leader()
                && self.raft(l).commit() >= self.raft(l).last_index()
            {
                return l;
            }
            self.tick_all(1);
        }
        panic!("no leader");
    }

    pub fn is_body(m: &Message, f: impl Fn(&Body) -> bool) -> bool {
        f(&m.body)
    }
}
