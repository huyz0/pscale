//! The log's disk, with the slow part taken out from under the store's lock.
//!
//! The node writes and syncs through [`StagedDisk`]. Once the store runs, a write only copies
//! into a staging buffer, or gives its own; the flushing session takes it ([`StagedDisk::take`]), writes and syncs
//! it on the real disk without the lock, hands back the result ([`StagedDisk::done`]) and only
//! then tells the node, whose own `sync` reports that result. File creation and removal, one of
//! each per 64 MiB of log, go straight through, so they run under the lock.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_sim::{FlushBuf, LogDisk};

/// A flush buffer grown past this by a large commit is not kept.
pub(crate) const SPARE_BYTES: usize = 8 << 20;

/// The real disk, shared by the node's wrapper and the flushing session.
#[derive(Clone)]
pub(crate) struct SharedDisk(Arc<Mutex<Box<dyn LogDisk + Send>>>);

impl SharedDisk {
    pub(crate) fn new(disk: Box<dyn LogDisk + Send>) -> Self {
        Self(Arc::new(Mutex::new(disk)))
    }

    fn with<R>(&self, f: impl FnOnce(&mut dyn LogDisk) -> R) -> R {
        // A disk has no state a panic could leave half changed: its files are.
        f(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut())
    }

    /// Writes and syncs one flush.
    pub(crate) fn flush(&self, flush: &mut Flush) -> io::Result<()> {
        self.with(|d| {
            let (file, offset) = (flush.file, flush.offset);
            let write = |at, part: &[u8]| d.write_at(file, offset + at, part);
            flush.data.write(write)?;
            d.sync(flush.file)
        })
    }
}

/// One staged flush: a write of whole blocks at an offset of a file.
#[derive(Default)]
pub(crate) struct Flush {
    file: u64,
    offset: u64,
    pub(crate) data: FlushBuf,
}

impl Flush {
    /// Whether writing it takes no longer than syncing it.
    pub(crate) fn is_small(&self) -> bool {
        self.data.len() <= 64 << 10
    }
}

/// See the module docs.
pub(crate) struct StagedDisk {
    pub(crate) disk: SharedDisk,
    /// Whether writes are staged; while the store opens they are not.
    staging: bool,
    staged: Option<Flush>,
    /// The last flush's buffer, reused.
    pub(crate) spare: Flush,
    /// The taken flush's result, until the node asks for it.
    synced: Option<io::Result<()>>,
}

impl StagedDisk {
    pub(crate) fn new(disk: SharedDisk) -> Self {
        Self {
            disk,
            staging: false,
            staged: None,
            spare: Flush::default(),
            synced: None,
        }
    }

    /// Whether writes are staged from now on, or go to the disk at once.
    pub(crate) fn stage(&mut self, staging: bool) {
        self.staging = staging;
    }

    /// The flush to write and sync outside the lock.
    pub(crate) fn take(&mut self) -> Option<Flush> {
        self.staged.take()
    }

    /// The result of the flush last taken.
    pub(crate) fn done(&mut self, mut flush: Flush, result: io::Result<()>) {
        if flush.data.own_len() <= SPARE_BYTES {
            flush.data.unlend();
            self.spare = flush;
        }
        self.synced = Some(result);
    }
}

impl LogDisk for StagedDisk {
    fn list(&mut self) -> io::Result<Vec<u64>> {
        self.disk.with(|d| d.list())
    }

    fn create(&mut self, file: u64) -> io::Result<()> {
        self.disk.with(|d| d.create(file))
    }

    fn write_at(&mut self, file: u64, offset: u64, data: &[u8]) -> io::Result<()> {
        if !self.staging {
            return self.disk.with(|d| d.write_at(file, offset, data));
        }
        let mut copy = FlushBuf::default();
        copy.vec().extend_from_slice(data);
        self.write_buf(file, offset, &mut copy)
    }

    fn write_buf(&mut self, file: u64, offset: u64, data: &mut FlushBuf) -> io::Result<()> {
        if !self.staging {
            return self.disk.with(|d| d.write_buf(file, offset, data));
        }
        if self.staged.is_some() {
            return Err(io::Error::other("a flush began before the last was taken"));
        }
        let mut f = std::mem::take(&mut self.spare);
        (f.file, f.offset) = (file, offset);
        f.data.clear();
        std::mem::swap(&mut f.data, data);
        self.staged = Some(f);
        Ok(())
    }

    fn sync(&mut self, file: u64) -> io::Result<()> {
        if !self.staging {
            return self.disk.with(|d| d.sync(file));
        }
        // Never say yes for a write nobody synced.
        self.synced
            .take()
            .unwrap_or_else(|| Err(io::Error::other("the flush was not synced")))
    }

    fn read_all(&mut self, file: u64, out: &mut Vec<u8>) -> io::Result<()> {
        self.disk.with(|d| d.read_all(file, out))
    }

    fn remove(&mut self, file: u64) -> io::Result<()> {
        self.disk.with(|d| d.remove(file))
    }
}

#[cfg(test)]
mod tests {
    use pscale_sim::SimDisk;

    use super::*;

    #[test]
    fn a_staged_write_is_synced_only_once_the_flush_was() {
        let shared = SharedDisk::new(Box::new(SimDisk::new()));
        let mut d = StagedDisk::new(shared.clone());
        d.create(1).unwrap();
        d.write_at(1, 0, &[1; 4096]).unwrap();
        d.sync(1).unwrap();
        d.stage(true);
        d.write_at(1, 4096, &[2; 4096]).unwrap();
        assert!(d.sync(1).is_err(), "nobody synced it");
        assert!(d.write_at(1, 8192, &[3; 4096]).is_err(), "one at a time");
        let mut out = Vec::new();
        d.read_all(1, &mut out).unwrap();
        assert_eq!(out, [1; 4096], "staged, not written");
        let mut f = d.take().unwrap();
        assert!(d.take().is_none());
        let r = shared.flush(&mut f);
        d.done(f, r);
        d.sync(1).unwrap();
        assert!(d.sync(1).is_err(), "a result counts once");
        d.read_all(1, &mut out).unwrap();
        assert_eq!(out[4096..], [2; 4096]);
        d.write_at(1, 8192, &[4; 4096]).unwrap();
        let f = d.take().unwrap();
        d.done(f, Err(io::Error::other("bad disk")));
        assert_eq!(d.sync(1).unwrap_err().to_string(), "bad disk");
        assert_eq!(d.list().unwrap(), [1]);
        d.remove(1).unwrap();
        assert_eq!(d.list().unwrap(), [0u64; 0]);
    }
}
