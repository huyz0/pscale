//! Persistence and output: every group's ready to the store and the outbox, one flush for all,
//! messages held until what they acknowledge is durable, committed records to the host.

use super::*;

impl<D: LogDisk, C: Ciphers> Node<D, C> {
    /// The flush the host was asked to sync is durable. An error stops every group, as a
    /// failed write does: the node must restart and replay.
    pub fn synced(&mut self, host: &mut impl Host) -> io::Result<()> {
        if let Err(e) = self.store.finish_flush() {
            self.stop_all();
            return Err(e);
        }
        self.release_in_flight();
        self.pump(host);
        Ok(())
    }

    /// Whether a write or a sync failed: every group stopped, and the node must restart and
    /// replay. The host checks it after each call that may write.
    pub fn failed(&self) -> bool {
        self.failed
    }

    fn stop_all(&mut self) {
        self.failed = true;
        for g in self.groups.values_mut() {
            g.stopped = true;
        }
    }

    /// Hands the durable entries in flight to Raft and their held messages to the outbox.
    fn release_in_flight(&mut self) {
        let mut done = std::mem::take(&mut self.in_flight);
        for p in done.drain(..) {
            let mut messages = p.messages;
            if let Some(g) = self.groups.get_mut(&p.group) {
                if let Some((t, i)) = p.last {
                    g.raft.persisted(t, i);
                }
                for m in messages.drain(..) {
                    let to = m.to;
                    self.outbox.entry(to).or_default().push(Envelope {
                        group: p.group,
                        msg: m,
                    });
                }
            }
            messages.clear();
            self.pool.push(messages);
        }
        self.in_flight = done;
    }

    /// Releases what waits for no write: nothing is dirty or in flight, so it is durable.
    fn release_buffered(&mut self) {
        std::mem::swap(&mut self.in_flight, &mut self.buffered);
        self.release_in_flight();
    }

    /// Collects every group's ready: messages to the outbox, persistence to the store,
    /// committed records to the host; starts a flush if none is in flight; sends the outbox.
    pub(super) fn pump(&mut self, host: &mut impl Host) {
        self.ids.clear();
        self.ids.extend(self.groups.keys());
        for i in 0..self.ids.len() {
            let group = self.ids[i];
            self.drain_recoverer(host, group);
            loop {
                let g = self.groups.get_mut(&group).expect("a group");
                if g.stopped || !g.raft.has_ready() {
                    break;
                }
                let rd = g.raft.ready();
                self.handle(host, group, rd);
            }
            let g = self.groups.get_mut(&group).expect("a group");
            drop_stale_window(host, group, g);
        }
        // A commit index alone waits for the next entry's flush: no message acknowledges it.
        if !self.store.in_flight() && self.store.is_urgent() {
            // Dirty, so it writes: what is buffered waits on this flush's sync.
            match self.store.begin_flush() {
                Ok(_) => {
                    std::mem::swap(&mut self.in_flight, &mut self.buffered);
                    host.sync();
                }
                // The store refuses from now on; the node must restart and replay.
                Err(_) => self.stop_all(),
            }
        } else if !self.store.in_flight() && !self.buffered.is_empty() {
            // Nothing due and nothing being written: what the held messages wait on is
            // already durable, so they go now rather than wait for the next write.
            self.release_buffered();
            // Raft may have more to do now that it knows the entries are durable.
            return self.pump(host);
        }
        for (to, batch) in std::mem::take(&mut self.outbox) {
            host.send(to, batch);
        }
    }

    fn drain_recoverer(&mut self, host: &mut impl Host, group: GroupId) {
        let g = self.groups.get_mut(&group).expect("a group");
        let Some(r) = g.recoverer.as_mut() else {
            return;
        };
        for m in r.take_messages() {
            let to = m.to;
            self.outbox
                .entry(to)
                .or_default()
                .push(Envelope { group, msg: m });
        }
        if let Some(record) = r.take_cas() {
            g.record.question += 1;
            host.config(ConfigRequest::Cas {
                group,
                origin: CasOrigin::Recoverer(g.record.question),
                expected: g.record.recovers.clone(),
                record,
            });
        }
        if matches!(r.phase(), RecoveryPhase::Done | RecoveryPhase::Abandoned) {
            g.recoverer = None;
        }
    }

    fn handle(&mut self, host: &mut impl Host, group: GroupId, mut rd: Ready) {
        for m in rd.messages.drain(..) {
            let to = m.to;
            self.outbox
                .entry(to)
                .or_default()
                .push(Envelope { group, msg: m });
        }
        if let Some((index, term)) = rd.reset {
            self.store.append(group, Some(0), &[], None, None);
            self.store.purge(group, index, term);
            let g = self.groups.get_mut(&group).expect("a group");
            g.applied = index;
            for (_, _, w) in g.own.drain(..) {
                host.dropped(group, w.seq, Dropped::Overwritten);
                g.spare.push(w.emptied());
            }
            host.reset(group);
        }
        if rd.must_persist() {
            self.store.append(
                group,
                rd.truncate_after,
                &rd.entries,
                rd.hard_state.as_ref(),
                rd.commit,
            );
        }
        if rd.must_persist() || !rd.persisted_messages.is_empty() {
            let mut messages = self.pool.pop().unwrap_or_default();
            messages.append(&mut rd.persisted_messages);
            self.buffered.push(Pending {
                group,
                last: rd.last_entry(),
                messages,
            });
        }
        let g = self.groups.get_mut(&group).expect("a group");
        if let Some(record) = rd.cas.take() {
            host.config(g.write_record(group, record));
        }
        for e in &rd.committed {
            if g.stopped {
                break;
            }
            let (term, index) = (e.term, e.index);
            host.entry(group, term, index);
            // Own windows before this entry, or at it under another term, were overwritten:
            // their records never commit.
            while let Some((_, _, w)) = g
                .own
                .pop_front_if(|o| o.1 < index || (o.1 == index && o.0 != term))
            {
                host.dropped(group, w.seq, Dropped::Overwritten);
                g.spare.push(w.emptied());
            }
            if e.kind != EntryKind::Normal {
                g.applied = e.index;
                continue;
            }
            // A window of this leader's own, still as it proposed it: apply its plaintext.
            let own = g.own.pop_front_if(|o| (o.0, o.1) == (term, index));
            let sealed_at_once = own.as_ref().is_some_and(|o| o.2.recs.is_empty());
            if sealed_at_once && host.committed(group, term, index) {
                g.spare.extend(own.map(|o| o.2.emptied()));
                g.applied = index;
                continue;
            }
            if let Some((_, _, w)) = own.filter(|_| !sealed_at_once) {
                self.sealer
                    .apply_order(w.recs.iter().map(|r| r.0), |ordinal| {
                        let (db, s, l) = w.recs[ordinal as usize];
                        host.apply(Applied {
                            group,
                            term,
                            index,
                            ordinal,
                            db,
                            data: &w.data[s..s + l],
                        });
                    });
                g.spare.push(w.emptied());
                g.applied = index;
                continue;
            }
            let r = self
                .sealer
                .open(group, term, index, &e.data, |db, ordinal, data| {
                    host.apply(Applied {
                        group,
                        term,
                        index,
                        ordinal,
                        db,
                        data,
                    });
                });
            match r {
                Ok(()) => {
                    for &db in self.sealer.parked() {
                        host.parked(group, index, db);
                    }
                    g.applied = index;
                }
                Err(err) => {
                    g.stopped = true;
                    host.fault(group, index, err);
                }
            }
        }
        g.raft.recycle(rd);
    }
}
