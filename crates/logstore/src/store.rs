//! The write side: one file set per node shared by every group, appended in flushes.
//!
//! Each flush is one write of whole 4 KiB blocks at the end of the current file and one
//! `fdatasync`; a synced block is never written again (OQ-50). A file is rotated at
//! `file_bytes`; the new file's first flush restates every group's hard state and purge point,
//! so an older file can be deleted once every group purged past its entries. A reopen always
//! starts a new file.

use std::collections::BTreeMap;
use std::io;

use pscale_raft::{Entry, HardState, Index, Term};
use pscale_sim::LogDisk;

use crate::aligned::AlignedBuf;
use crate::format::Encoder;
use crate::replay::{GroupLog, OpenError, replay};

/// How a store runs.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// A file is rotated once it reaches this size.
    pub file_bytes: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            file_bytes: 64 << 20,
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

/// The log store of one node (see the module docs).
#[derive(Debug)]
pub struct LogStore<D: LogDisk> {
    disk: D,
    opts: Options,
    file: u64,
    offset: u64,
    seq: u64,
    buf: AlignedBuf,
    records: u64,
    groups: BTreeMap<u64, Group>,
    /// Per live file, each group's highest entry index in it.
    files: BTreeMap<u64, BTreeMap<u64, Index>>,
    /// The flush written and not yet synced: its file, and whether it was the file's first.
    inflight: Option<(u64, bool)>,
    /// The newest file whose first flush (restating every group) is synced: every older file
    /// may go once its entries are purged.
    restated: u64,
    failed: bool,
}

impl<D: LogDisk> LogStore<D> {
    /// Opens the store on `disk`: replays every file and returns each group's persisted log.
    pub fn open(mut disk: D, opts: Options) -> Result<(Self, BTreeMap<u64, GroupLog>), OpenError> {
        let r = replay(&mut disk)?;
        let file = r.files.keys().next_back().map_or(1, |f| f + 1);
        disk.create(file)?;
        let mut s = Self {
            disk,
            opts,
            file,
            offset: 0,
            seq: r.max_seq + 1,
            buf: AlignedBuf::default(),
            records: 0,
            groups: BTreeMap::new(),
            files: r.files,
            inflight: None,
            restated: 0,
            failed: false,
        };
        s.files.insert(file, BTreeMap::new());
        if let Some((f, o)) = r.cut {
            s.enc().resume(f, o);
            s.records += 1;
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
        if let Some(t) = truncate_after {
            self.enc().truncate(group, t);
            self.records += 1;
        }
        for e in entries {
            self.enc().entry(group, e);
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
    }

    /// Records that `group` left this node: its entries and state are dropped, and it no
    /// longer keeps a file alive.
    pub fn forget(&mut self, group: u64) {
        self.groups.remove(&group);
        for f in self.files.values_mut() {
            f.remove(&group);
        }
        self.enc().forget(group);
        self.records += 1;
    }

    /// Whether a flush has anything to write.
    pub fn is_dirty(&self) -> bool {
        self.records > 0
    }

    /// Writes and syncs everything appended since the last flush: one write, one
    /// `fdatasync` ([`Self::begin_flush`] then [`Self::finish_flush`]). Once this returns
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
        let Some((file, first)) = self.inflight else {
            return Ok(());
        };
        let r = self.sync(file, first);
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
        self.disk
            .write_at(self.file, self.offset, self.buf.data())?;
        self.inflight = Some((self.file, self.offset == 0));
        self.offset += len;
        self.buf.clear();
        self.records = 0;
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

    fn sync(&mut self, file: u64, first: bool) -> io::Result<()> {
        self.disk.sync(file)?;
        self.inflight = None;
        if first {
            self.restated = file;
        }
        self.delete_purged()
    }

    /// Deletes the oldest files whose entries every group has purged.
    fn delete_purged(&mut self) -> io::Result<()> {
        while let Some((&f, groups)) = self.files.first_key_value() {
            if f >= self.restated {
                break;
            }
            let purged = groups
                .iter()
                .all(|(g, &max)| self.groups.get(g).is_some_and(|st| st.purged.0 >= max));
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
