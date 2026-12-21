//! The content digest of an SST being written (decision OQ-21): SHA-256 of its plaintext
//! sections and directory, equal on every node that writes the same rows under any keys.

use pscale_crypto::Sha256;
use pscale_sst::writer::DigestSink;
use std::sync::{Arc, Mutex, PoisonError};

/// A digest fed by a writer that owns its sink.
#[derive(Default)]
pub(crate) struct Digest(Arc<Mutex<Sha256>>);

impl Digest {
    /// The sink to give the writer ([`pscale_sst::SstWriter::with_digest`]).
    pub(crate) fn sink<'k>(&self) -> DigestSink<'k> {
        let d = Arc::clone(&self.0);
        Box::new(move |b| d.lock().unwrap_or_else(PoisonError::into_inner).update(b))
    }

    /// The digest of what was written.
    pub(crate) fn finish(self) -> [u8; 32] {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner)).finish()
    }
}
