//! The job's outputs: zstd SSTs cut between databases once past the target size, and inside a
//! database between keys once past the maximum (decisions OQ-34, OQ-54). Range tombstones go
//! into the output open when the merge passes their start.

use super::{Options, Output, Outputs};
use pscale_crypto::Sha256;
use pscale_sst::bound::db_of;
use pscale_sst::entry::{EntryRef, RangeTombstone};
use pscale_sst::error::{Error, Result};
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{Keyring, SstWriter};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A sink that counts the bytes written through it.
#[derive(Debug)]
pub(crate) struct Counted<W> {
    inner: W,
    bytes: Arc<AtomicU64>,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

struct Open<'k, W: Write, Z: ZoneExtractor> {
    writer: SstWriter<'k, Counted<W>, Z>,
    bytes: Arc<AtomicU64>,
    digest: Arc<Mutex<Sha256>>,
    id: u128,
}

/// The outputs being written.
pub(crate) struct Writer<'k, 'o, O: Outputs, Z: ZoneExtractor + Clone> {
    opts: &'k Options,
    zones: Z,
    keys: &'k dyn Keyring,
    outs: &'o mut O,
    open: Option<Open<'k, O::W, Z>>,
    done: Vec<Output<O::W>>,
    tombs: Vec<RangeTombstone>,
    next_tomb: usize,
    last_db: u64,
    last_key: Vec<u8>,
    pub(crate) entries: u64,
    peak: usize,
}

impl<'k, 'o, O: Outputs, Z: ZoneExtractor + Clone> Writer<'k, 'o, O, Z> {
    /// Outputs for `tombs` (sorted by start) and the entries to come.
    pub(crate) fn new(
        opts: &'k Options,
        zones: Z,
        keys: &'k dyn Keyring,
        outs: &'o mut O,
        tombs: Vec<RangeTombstone>,
    ) -> Self {
        Writer {
            opts,
            zones,
            keys,
            outs,
            open: None,
            done: Vec::new(),
            tombs,
            next_tomb: 0,
            last_db: 0,
            last_key: Vec::with_capacity(64),
            entries: 0,
            peak: 0,
        }
    }

    fn start(&mut self) -> Result<()> {
        let (id, sink) = self.outs.next()?;
        let bytes = Arc::new(AtomicU64::new(0));
        let digest = Arc::new(Mutex::new(Sha256::new()));
        let d = Arc::clone(&digest);
        let sink = Counted {
            inner: sink,
            bytes: Arc::clone(&bytes),
        };
        let writer = SstWriter::new(
            sink,
            self.opts.writer.clone(),
            self.zones.clone(),
            id,
            self.keys,
        )?
        .with_digest(Box::new(move |b: &[u8]| {
            d.lock().unwrap_or_else(|p| p.into_inner()).update(b)
        }));
        self.open = Some(Open {
            writer,
            bytes,
            digest,
            id,
        });
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        self.peak = self.peak.max(self.held());
        let Some(o) = self.open.take() else {
            return Ok(());
        };
        let (meta, sink) = o.writer.finish()?;
        debug_assert_eq!(meta.sst_id, o.id);
        let digest = Arc::try_unwrap(o.digest)
            .map_err(|_| Error::Corrupt("the digest sink outlived its writer"))?
            .into_inner()
            .unwrap_or_else(|p| p.into_inner())
            .finish();
        self.done.push(Output {
            meta,
            sink: sink.inner,
            digest,
        });
        Ok(())
    }

    /// Adds the range tombstones that start before `key` (all of them for none).
    fn tombstones_before(&mut self, key: Option<&[u8]>) -> Result<()> {
        while let Some(t) = self.tombs.get(self.next_tomb) {
            if key.is_some_and(|k| t.start.as_slice() >= k) {
                return Ok(());
            }
            let t = t.clone();
            if self.open.is_none() {
                self.start()?;
            }
            let w = &mut self.open.as_mut().expect("started").writer;
            match w.add_tombstone(t.clone()) {
                Ok(()) => {}
                Err(Error::TooLarge(_)) => {
                    // This SST's tombstones are full: cut, and put it in the next.
                    self.finish()?;
                    self.start()?;
                    self.open
                        .as_mut()
                        .expect("started")
                        .writer
                        .add_tombstone(t)?;
                }
                Err(e) => return Err(e),
            }
            self.next_tomb += 1;
        }
        Ok(())
    }

    /// Adds the next kept entry, cutting first when the output is past its size.
    pub(crate) fn add(&mut self, e: EntryRef<'_>) -> Result<()> {
        let db = db_of(e.key).ok_or(Error::TooLarge("a key shorter than its database id"))?;
        if let Some(o) = &self.open {
            let bytes = o.bytes.load(Ordering::Relaxed);
            let new_db = db != self.last_db;
            let new_key = e.key != self.last_key.as_slice();
            if (new_db && bytes >= self.opts.target_bytes)
                || (new_key && bytes >= self.opts.max_bytes)
            {
                self.finish()?;
            }
        }
        self.tombstones_before(Some(e.key))?;
        if self.open.is_none() {
            self.start()?;
        }
        self.open.as_mut().expect("started").writer.add(e)?;
        self.last_db = db;
        self.last_key.clear();
        self.last_key.extend_from_slice(e.key);
        self.entries += 1;
        Ok(())
    }

    /// Writes what is left and returns every output, and the most bytes the writer held (as
    /// each output was about to finish: what it holds grows until then).
    pub(crate) fn close(mut self) -> Result<(Vec<Output<O::W>>, usize)> {
        self.tombstones_before(None)?;
        self.finish()?;
        Ok((self.done, self.peak))
    }

    /// Bytes the open writer holds in memory.
    fn held(&self) -> usize {
        self.open.as_ref().map_or(0, |o| o.writer.held())
    }
}
