//! Building the L0 SST of one frozen part: a pure function of its rows, so that every node that
//! applied the same log builds the same content (decision OQ-21).

use bytes::Bytes;
use pscale_bucket::Memtable;
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{EntryRef, Keyring, Kind, Result, SstMeta, SstWriter, WriterOptions};

use crate::digest::Digest;

/// A built SST, not yet written anywhere.
#[derive(Clone, Debug)]
pub struct Built {
    /// Its directory.
    pub meta: SstMeta,
    /// The object.
    pub object: Bytes,
    /// The digest of its content.
    pub digest: [u8; 32],
}

/// Writes every version in `table` into one SST named `id`. Fails as revoked if one of its
/// databases is.
pub fn flush<Z: ZoneExtractor>(
    table: &Memtable,
    id: u128,
    opts: &WriterOptions,
    zones: Z,
    keys: &dyn Keyring,
) -> Result<Built> {
    let digest = Digest::default();
    let out = Vec::with_capacity(table.bytes() / 2);
    let mut w = SstWriter::new(out, opts.clone(), zones, id, keys)?.with_digest(digest.sink());
    for (key, v) in table.iter() {
        w.add(EntryRef {
            key,
            ts: v.ts.as_u64(),
            kind: if v.value.is_some() {
                Kind::Put
            } else {
                Kind::Delete
            },
            value: v.value.unwrap_or(&[]),
        })?;
    }
    let (meta, object) = w.finish()?;
    Ok(Built {
        meta,
        object: Bytes::from(object),
        digest: digest.finish(),
    })
}
