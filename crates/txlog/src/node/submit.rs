//! Records on their way into the log: windows, and the entries that they become.

use bytes::Bytes;

use super::*;

impl<D: LogDisk, C: Ciphers> Node<D, C> {
    /// Adds a record of `db` to `group`'s open window; returns the window's sequence number
    /// and the record's ordinal in it. Closes the window once it reaches `window_bytes`.
    pub fn submit(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        db: u64,
        record: &[u8],
    ) -> Result<(u64, u32), SubmitError> {
        self.may_submit(host, group, db, record.len())?;
        let write = |to: &mut Vec<u8>| to.extend_from_slice(record);
        Ok(self.add(host, group, db, record.len(), write))
    }

    /// [`Node::submit`] of a record of `len` bytes that `write` appends to what it is given. One that fills
    /// a window alone is written into its entry at once, and the host is told [`Host::committed`].
    pub fn submit_with(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        db: u64,
        len: usize,
        write: impl FnOnce(&mut Vec<u8>),
    ) -> Result<(u64, u32), SubmitError> {
        self.may_submit(host, group, db, len)?;
        if len < self.settings.window_bytes {
            return Ok(self.add(host, group, db, len, write));
        }
        let seq = self.groups[&group].window.seq;
        self.propose(host, group, |sealer, _, at, payload| {
            sealer.seal_one(at, db, len, write, payload)
        });
        self.pump(host);
        Ok((seq, 0))
    }

    /// Whether `group` takes a record of `len` bytes of `db`; its window is empty then if it is a large one.
    fn may_submit(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        db: u64,
        len: usize,
    ) -> Result<(), SubmitError> {
        let g = self.groups.get_mut(&group).ok_or(SubmitError::NoGroup)?;
        if g.raft.role() != Role::Leader {
            return Err(SubmitError::NotLeader(g.raft.leader()));
        }
        self.sealer
            .has_keys(std::iter::once(db))
            .map_err(|_| SubmitError::NoKey(db))?;
        drop_stale_window(host, group, g);
        if len >= self.settings.window_bytes && !g.window.recs.is_empty() {
            // Raft may refuse the large record; those before it must not fail with it.
            self.close(host, group);
        }
        Ok(())
    }

    /// Adds a record to the open window, after [`Self::may_submit`].
    fn add(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        db: u64,
        len: usize,
        write: impl FnOnce(&mut Vec<u8>),
    ) -> (u64, u32) {
        let g = self.groups.get_mut(&group).expect("checked before");
        let w = &mut g.window;
        if w.recs.is_empty() {
            w.term = g.raft.term();
        }
        let start = w.data.len();
        write(&mut w.data);
        debug_assert_eq!(w.data.len(), start + len);
        w.recs.push((db, start, w.data.len() - start));
        let at = (w.seq, (w.recs.len() - 1) as u32);
        if w.data.len() >= self.settings.window_bytes {
            self.close(host, group);
            self.pump(host);
        }
        at
    }

    /// Whether [`Node::close_windows`] has something to close.
    pub fn has_open_window(&self) -> bool {
        self.groups.values().any(|g| !g.window.recs.is_empty())
    }

    /// Closes every open window: one entry per group (the `txlog.window` timer).
    pub fn close_windows(&mut self, host: &mut impl Host) {
        self.ids.clear();
        self.ids.extend(
            self.groups
                .iter()
                .filter(|(_, g)| !g.window.recs.is_empty())
                .map(|(&id, _)| id),
        );
        for i in 0..self.ids.len() {
            self.close(host, self.ids[i]);
        }
        self.pump(host);
    }

    fn close(&mut self, host: &mut impl Host, group: GroupId) {
        self.propose(host, group, |sealer, w, (group, term, index), payload| {
            let record = |o: u32| {
                let (db, s, l) = w.recs[o as usize];
                (db, &w.data[s..s + l])
            };
            sealer.seal(group, term, index, w.recs.len(), record, payload)
        });
    }

    /// Proposes the window as the entry that `seal` makes of it.
    fn propose(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        seal: impl FnOnce(
            &mut Sealer<C>,
            &Window,
            (u64, Term, Index),
            &mut Vec<u8>,
        ) -> Result<(), SealError>,
    ) {
        let g = self.groups.get_mut(&group).expect("a group");
        let seq = g.window.seq;
        let (term, index) = (g.raft.term(), g.raft.last_index() + 1);
        let mut payload = Vec::new();
        let at = (group, term, index);
        let sealed = seal(&mut self.sealer, &g.window, at, &mut payload);
        if let Err(e) = sealed {
            // A key revoked between submit and close: the window is not proposed.
            g.window.clear_for(seq + 1);
            host.dropped(group, seq, Dropped::Seal(e));
            return;
        }
        // Sealed into an exact reservation: the entry takes the buffer without a copy.
        let payload = Bytes::from(payload);
        match g.raft.propose_with(payload.len(), |t, i| {
            // The seal's key and associated data name (term, index): a mismatch would give an
            // entry nobody can open, so it is checked in release too; it costs a compare.
            assert_eq!((t, i), (term, index), "the seal names the entry");
            payload
        }) {
            Ok((t, i)) => {
                host.proposed(group, seq, t, i);
                let mut next = g.spare.pop().unwrap_or_default();
                next.clear_for(seq + 1);
                let w = std::mem::replace(&mut g.window, next);
                g.own.push_back((t, i, w));
            }
            Err(why) => {
                g.window.clear_for(seq + 1);
                host.dropped(group, seq, Dropped::Propose(why));
            }
        }
    }
}

/// Drops `g`'s open window if the term it was filled in has ended here: its records would
/// otherwise be proposed by a later term of this node, after a step-down that ended their
/// transactions, and above commits of the leaders between.
pub(super) fn drop_stale_window(host: &mut impl Host, group: GroupId, g: &mut Group) {
    let w = &mut g.window;
    if w.recs.is_empty() || (g.raft.role() == Role::Leader && g.raft.term() == w.term) {
        return;
    }
    let seq = w.seq;
    w.clear_for(seq + 1);
    host.dropped(
        group,
        seq,
        Dropped::Propose(ProposeError::NotLeader(g.raft.leader())),
    );
}
