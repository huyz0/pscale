//! Recoverers beside the cluster: started against the record, ticked, their CAS applied.

use super::*;

impl Cluster {
    /// Starts a recovery run by `rid` against the record as it stands.
    pub fn recover(&mut self, rid: NodeId) {
        let r = Recoverer::new(rid, self.record.clone(), 5, 10);
        self.add_recoverer(rid, r);
    }

    pub fn add_recoverer(&mut self, rid: NodeId, mut r: Recoverer) {
        self.net.extend(r.take_messages());
        self.recoverers.insert(rid, r);
    }

    pub(super) fn drain_recoverers(&mut self) {
        let ids: Vec<NodeId> = self.recoverers.keys().copied().collect();
        for rid in ids {
            let r = self.recoverers.get_mut(&rid).unwrap();
            let msgs = r.take_messages();
            let cas = r.take_cas();
            self.net.extend(msgs);
            if let Some(rec) = cas {
                // If-Match on the version it read: its seq is one above.
                let ok = rec.seq == self.record.seq + 1;
                if ok {
                    self.record = rec;
                }
                self.cas_log.push((rid, ok));
                let r = self.recoverers.get_mut(&rid).unwrap();
                r.cas_done(ok);
                let msgs = r.take_messages();
                self.net.extend(msgs);
            }
        }
    }

    pub fn tick_recoverers(&mut self) {
        for r in self.recoverers.values_mut() {
            r.tick();
        }
        self.drain_recoverers();
    }
}
