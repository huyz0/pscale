//! The write side: one file set per node shared by every group, appended in flushes.
//!
//! Each flush writes whole 4 KiB blocks at the end of the current file, at once or in several
//! writes if it lends large entries, and then does one `fdatasync`; a synced block of records is never written again (OQ-50). A file is rotated at
//! `file_bytes`; the new file's first flush restates every group's hard state and purge point,
//! so an older file can be deleted once every group purged past its entries. A reopen always
//! starts a new file.

use std::collections::BTreeMap;
use std::io;

use pscale_raft::{Entry, HardState, Index, Term};
use pscale_sim::{FlushBuf, LogDisk};

use crate::format::Encoder;
use crate::replay::{GroupLog, OpenError, replay};

/// How a store runs.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// A file is rotated once it reaches this size.
    pub file_bytes: u64,
    /// An entry's payload that is as long as this goes to the disk from where it lies, without a copy
    /// in memory first.
    pub lend_from: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            file_bytes: 64 << 20,
            lend_from: 256 << 10,
        }
    }
}

/// What the store keeps of a group to restate it in a new file.
#[derive(Clone, Debug, Default)]
struct Group {
    hard_state: Option<HardState>,
    commit: Option<Index>,
    purged: (Index, Term),
}

/// A purge or forget waiting for the flush that holds its record to be synced: until then no
/// file may be deleted on its account.
#[derive(Clone, Debug)]
enum Mark {
    /// A group's purge point.
    Purge(u64, Index),
    /// A group left: the files its entries keep alive.
    Forget(Vec<u64>),
}

/// The log store of one node (see the module docs).
#[derive(Debug)]
pub struct LogStore<D: LogDisk> {
    disk: D,
    opts: Options,
    file: u64,
    offset: u64,
    seq: u64,
    buf: FlushBuf,
    records: u64,
    /// Whether the pending flush holds anything but commit indexes and restatements, which
    /// may wait for the next one that does.
    urgent: bool,
    groups: BTreeMap<u64, Group>,
    /// Per live file, each group's highest entry index in it.
    files: BTreeMap<u64, BTreeMap<u64, Index>>,
    /// Each group's purge point as synced: what file deletion goes by.
    durable_purged: BTreeMap<u64, Index>,
    /// Per file, how many forgotten groups' entries keep it until their record is synced.
    pinned: BTreeMap<u64, u32>,
    /// Marks of the pending flush, and of the flush written and not yet synced.
    marks: Vec<Mark>,
    inflight_marks: Vec<Mark>,
    /// The flush written and not yet synced: its file, and whether it holds the file's
    /// restatement of every group.
    inflight: Option<(u64, bool)>,
    /// Whether the pending flush holds a restatement of every group.
    restating: bool,
    /// The newest file whose restatement of every group is synced: every older file
    /// may go once its entries are purged.
    restated: u64,
    failed: bool,
}

impl<D: LogDisk> LogStore<D> {
    /// Opens the store on `disk`: replays every file and returns each group's persisted log.
    ///
    /// Everything replayed is synced first: after a process crash the unsynced writes of the
    /// last flush may still be readable, and what a reopen returns must survive a power loss.
    /// A torn tail is then marked as cut by a flush of its own, synced before any other.
    pub fn open(mut disk: D, opts: Options) -> Result<(Self, BTreeMap<u64, GroupLog>), OpenError> {
        let r = replay(&mut disk)?;
        for &f in r.files.keys() {
            disk.sync(f)?;
        }
        let file = r.files.keys().next_back().map_or(1, |f| f + 1);
        disk.create(file)?;
        let mut s = Self {
            disk,
            opts,
            file,
            offset: 0,
            seq: r.max_seq + 1,
            buf: FlushBuf::default(),
            records: 0,
            urgent: false,
            groups: BTreeMap::new(),
            files: r.files,
            durable_purged: r.groups.iter().map(|(&g, st)| (g, st.log.base)).collect(),
            pinned: BTreeMap::new(),
            marks: Vec::new(),
            inflight_marks: Vec::new(),
            inflight: None,
            restating: false,
            restated: 0,
            failed: false,
        };
        s.files.insert(file, BTreeMap::new());
        if let Some((f, o)) = r.cut {
            // Alone in one block: no torn part of it can survive to look like a later flush.
            s.enc().resume(f, o);
            s.records += 1;
            s.flush()?;
        }
        let groups: BTreeMap<u64, GroupLog> =
            r.groups.into_iter().map(|(g, st)| (g, st.log)).collect();
        for (&g, log) in &groups {
            s.groups.insert(
                g,
                Group {
                    hard_state: Some(log.hard_state.clone()),
                    commit: None,
                    purged: (log.base, log.base_term),
                },
            );
        }
        s.restate();
        Ok((s, groups))
    }

    fn enc(&mut self) -> Encoder<'_> {
        Encoder {
            out: self.buf.vec(),
            seq: self.seq,
        }
    }

    /// Writes every group's hard state and purge point into the pending flush.
    fn restate(&mut self) {
        self.restating = true;
        let groups = std::mem::take(&mut self.groups);
        for (&g, st) in &groups {
            if let Some(hs) = &st.hard_state {
                let mut hs = hs.clone();
                if let Some(c) = st.commit {
                    hs.commit = c;
                }
                self.enc().hard_state(g, &hs);
                self.records += 1;
            } else if let Some(c) = st.commit {
                self.enc().commit(g, c);
                self.records += 1;
            }
            if st.purged.0 > 0 {
                self.enc().purge(g, st.purged.0, st.purged.1);
                self.records += 1;
            }
        }
        self.groups = groups;
    }

    /// Adds one group's persistence to the pending flush, as a `Ready` hands it over:
    /// truncate after `truncate_after`, then `entries`, `hard_state` and `commit`.
    pub fn append(
        &mut self,
        group: u64,
        truncate_after: Option<Index>,
        entries: &[Entry],
        hard_state: Option<&HardState>,
        commit: Option<Index>,
    ) {
        self.urgent |= truncate_after.is_some() || !entries.is_empty() || hard_state.is_some();
        if let Some(t) = truncate_after {
            self.enc().truncate(group, t);
            self.records += 1;
        }
        for e in entries {
            if e.data.len() >= self.opts.lend_from {
                self.enc().entry_before_data(group, e);
                self.buf.lend(e.data.clone());
            } else {
                self.buf.reserve(e.data.len());
                self.enc().entry(group, e);
            }
            self.records += 1;
        }
        if let Some(last) = entries.last() {
            let max = self
                .files
                .entry(self.file)
                .or_default()
                .entry(group)
                .or_default();
            *max = (*max).max(last.index);
        }
        let st = self.groups.entry(group).or_default();
        if let Some(hs) = hard_state {
            st.hard_state = Some(hs.clone());
            st.commit = None;
            self.enc().hard_state(group, hs);
            self.records += 1;
        }
        if let Some(c) = commit {
            self.groups.entry(group).or_default().commit = Some(c);
            self.enc().commit(group, c);
            self.records += 1;
        }
    }

    /// Records that `group`'s entries up to `index` (of `term`) are in the object store.
    pub fn purge(&mut self, group: u64, index: Index, term: Term) {
        let st = self.groups.entry(group).or_default();
        if index <= st.purged.0 {
            return;
        }
        st.purged = (index, term);
        self.enc().purge(group, index, term);
        self.records += 1;
        self.urgent = true;
        self.marks.push(Mark::Purge(group, index));
    }

    /// Records that `group` left this node: its entries and state are dropped, and it no
    /// longer keeps a file alive.
    pub fn forget(&mut self, group: u64) {
        self.groups.remove(&group);
        // A group of the same id made later starts from nothing: no purge of this one may
        // count for it.
        self.durable_purged.remove(&group);
        let stale = |m: &Mark| matches!(m, Mark::Purge(g, _) if *g == group);
        self.marks.retain(|m| !stale(m));
        self.inflight_marks.retain(|m| !stale(m));
        let mut held = Vec::new();
        for (&f, groups) in &mut self.files {
            if groups.remove(&group).is_some() {
                *self.pinned.entry(f).or_default() += 1;
                held.push(f);
            }
        }
        self.marks.push(Mark::Forget(held));
        self.enc().forget(group);
        self.records += 1;
        self.urgent = true;
    }

    /// Whether a flush has anything to write.
    pub fn is_dirty(&self) -> bool {
        self.records > 0
    }

    /// Whether the pending flush holds anything that must reach the disk soon. A commit index
    /// need not: Raft recomputes it, and a file's restatement of every group is due only when
    /// something else is written there. Flushing them alone would cost a second `fdatasync`
    /// per commit.
    pub fn is_urgent(&self) -> bool {
        self.urgent
    }

    /// Writes and syncs everything appended since the last flush: one write, or several if
    /// large entries are lent, and one `fdatasync` ([`Self::begin_flush`] then [`Self::finish_flush`]). Once this returns
    /// `Ok`, all of it survives a crash. An `Err` says nothing either way (the data may be
    /// durable, and a later step such as deleting a purged file failed); the store then refuses
    /// every further flush: the node must restart and replay.
    pub fn flush(&mut self) -> io::Result<()> {
        if self.begin_flush()? {
            self.finish_flush()?;
        }
        Ok(())
    }

    /// Writes everything appended since the last flush, without syncing it; false when there
    /// was nothing to write. Appends may continue for the next flush meanwhile; the next
    /// `begin_flush` waits for [`Self::finish_flush`], so a later flush is never written
    /// before an earlier one is synced (what replay's torn-tail rule rests on). A crash before
    /// the finish may lose or tear this write.
    pub fn begin_flush(&mut self) -> io::Result<bool> {
        if self.failed {
            return Err(io::Error::other("log store failed earlier"));
        }
        assert!(self.inflight.is_none(), "one flush in flight at a time");
        if self.records == 0 {
            return Ok(false);
        }
        let r = self.write();
        if r.is_err() {
            self.failed = true;
        }
        r.map(|()| true)
    }

    /// Syncs the write [`Self::begin_flush`] started; once `Ok`, it survives a crash. Then
    /// deletes the files every group purged past. A call with no flush in flight does nothing.
    pub fn finish_flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("log store failed earlier"));
        }
        let Some((file, restating)) = self.inflight else {
            return Ok(());
        };
        let r = self.sync(file, restating);
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    /// Whether a flush was begun and not finished.
    pub fn in_flight(&self) -> bool {
        self.inflight.is_some()
    }

    fn write(&mut self) -> io::Result<()> {
        let records = self.records;
        self.enc().end(records);
        self.buf.pad();
        let len = self.buf.len() as u64;
        self.disk.write_buf(self.file, self.offset, &mut self.buf)?;
        self.inflight = Some((self.file, std::mem::take(&mut self.restating)));
        std::mem::swap(&mut self.marks, &mut self.inflight_marks);
        self.offset += len;
        self.records = 0;
        self.urgent = false;
        self.seq += 1;
        if self.offset >= self.opts.file_bytes {
            // The next flush opens a new file and restates every group first.
            self.file += 1;
            self.offset = 0;
            self.disk.create(self.file)?;
            self.files.insert(self.file, BTreeMap::new());
            self.restate();
        }
        Ok(())
    }

    fn sync(&mut self, file: u64, restating: bool) -> io::Result<()> {
        self.disk.sync(file)?;
        self.inflight = None;
        if restating {
            self.restated = file;
        }
        for m in self.inflight_marks.drain(..) {
            match m {
                Mark::Purge(g, index) => {
                    let p = self.durable_purged.entry(g).or_default();
                    *p = (*p).max(index);
                }
                Mark::Forget(files) => {
                    for f in files {
                        if let Some(n) = self.pinned.get_mut(&f) {
                            *n -= 1;
                            if *n == 0 {
                                self.pinned.remove(&f);
                            }
                        }
                    }
                }
            }
        }
        self.delete_purged()
    }

    /// Deletes the oldest files whose entries every group has purged.
    fn delete_purged(&mut self) -> io::Result<()> {
        while let Some((&f, groups)) = self.files.first_key_value() {
            if f >= self.restated || self.pinned.contains_key(&f) {
                break;
            }
            let purged = groups
                .iter()
                .all(|(g, &max)| self.durable_purged.get(g).is_some_and(|&p| p >= max));
            if !purged {
                break;
            }
            self.disk.remove(f)?;
            self.files.remove(&f);
        }
        Ok(())
    }

    /// The disk, for checks.
    pub fn disk(&self) -> &D {
        &self.disk
    }

    /// The disk, to inject faults.
    pub fn disk_mut(&mut self) -> &mut D {
        &mut self.disk
    }

    /// Gives the disk back, as a crash or a clean stop leaves it.
    pub fn into_disk(self) -> D {
        self.disk
    }

    /// The live files, oldest first.
    pub fn files(&self) -> Vec<u64> {
        self.files.keys().copied().collect()
    }
}
