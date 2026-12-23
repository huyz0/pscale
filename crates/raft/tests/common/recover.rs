//! Recoverers beside the cluster: started against the record, ticked, their CAS applied.

use super::*;

/// A recovery of `record` run by `rid` that has claimed its epoch and asks for promises.
pub fn claimed(rid: NodeId, record: ConfigRecord, gather: u64, retry: u64) -> Recoverer {
    claim(Recoverer::new(rid, record, gather, retry))
}

/// Takes `r` through its asking and its claim.
pub fn claim(mut r: Recoverer) -> Recoverer {
    let asks = r.take_messages();
    for m in &asks {
        let Body::Ask { epoch, .. } = m.body else {
            panic!("{m:?} before the claim");
        };
        r.step(Message {
            from: m.to,
            to: m.from,
            term: 0,
            epoch: 0,
            body: Body::Willing { epoch },
        });
    }
    let claim = r.take_cas().expect("every voter is willing");
    assert_eq!(claim.claimed, r.epoch());
    r.cas_done(true);
    r
}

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
