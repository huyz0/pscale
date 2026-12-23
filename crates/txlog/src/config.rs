//! The group's config record on the object store (OQ-50), through `pscale-blob`: read with one
//! GET, written with `If-Match` on the version read (create-only for the first), MACed under
//! the cell integrity key (OQ-31) and carrying its writer and a nonce, so that a read-back after
//! an ambiguous write tells our bytes from a rival's equal record.
//!
//! The record is `"PSCF" | format u8 | group u64 | writer u64 | nonce u64 | epoch u64 |
//! claimed u64 | seq u64 | term u64 | voters | outgoing | learners | tag [32]`, each set `count u16 | id u64*`, integers
//! big-endian, the tag HMAC-SHA-256 over everything before it. The group inside means a record
//! copied to another group's key fails its check.

use std::collections::BTreeSet;

use bytes::Bytes;
use pscale_blob::{Blob, BlobError, ByteRange, ObjectKey, Priority, Version};
use pscale_crypto::MacKey;
use pscale_raft::{ConfigRecord, NodeId};

use crate::GroupId;

const MAGIC: &[u8; 4] = b"PSCF";
/// The record format this code writes. Format 1, which no release wrote, had no `claimed`.
pub const FORMAT: u8 = 2;
const TAG: usize = 32;

/// Why a config record could not be read or written.
#[derive(Debug)]
pub enum ConfigError {
    /// The object store failed; `BlobError::Ambiguous` means a write may have landed.
    Blob(BlobError),
    /// The record is not one this cell wrote for this group: bad tag, format or group.
    Integrity,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Blob(e) => write!(f, "{e}"),
            Self::Integrity => f.write_str("it was not written by this cluster"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<BlobError> for ConfigError {
    fn from(e: BlobError) -> Self {
        Self::Blob(e)
    }
}

/// The object key of `group`'s record: derived, never listed. `cluster` is a number of the cluster's
/// own, since several may share an object store and each has a group 1.
pub fn key(cluster: u64, group: GroupId) -> ObjectKey {
    ObjectKey::new(&format!("txlog/{cluster:016x}/{group}/config")).expect("a valid key")
}

fn put_set(out: &mut Vec<u8>, s: &BTreeSet<NodeId>) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    for id in s {
        out.extend_from_slice(&id.to_be_bytes());
    }
}

/// `record` of `group` as written by `writer` with `nonce`, tagged under `mac`.
pub fn encode(
    mac: &MacKey,
    group: GroupId,
    writer: NodeId,
    nonce: u64,
    record: &ConfigRecord,
) -> Bytes {
    let mut out = Vec::with_capacity(
        72 + 8 * (record.voters.len() + record.outgoing.len() + record.learners.len()) + TAG,
    );
    out.extend_from_slice(MAGIC);
    out.push(FORMAT);
    for v in [
        group,
        writer,
        nonce,
        record.epoch,
        record.claimed,
        record.seq,
        record.term,
    ] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    for s in [&record.voters, &record.outgoing, &record.learners] {
        put_set(&mut out, s);
    }
    let tag = mac.sign(&out);
    out.extend_from_slice(&tag);
    Bytes::from(out)
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take::<8>().map(u64::from_be_bytes)
    }
    fn set(&mut self) -> Option<BTreeSet<NodeId>> {
        let n = u16::from_be_bytes(self.take::<2>()?);
        (0..n).map(|_| self.u64()).collect()
    }
}

/// The record in `bytes` if `mac` verifies it and it names `group`.
pub fn decode(mac: &MacKey, group: GroupId, bytes: &[u8]) -> Result<ConfigRecord, ConfigError> {
    let body_len = bytes.len().checked_sub(TAG).ok_or(ConfigError::Integrity)?;
    let (body, tag) = bytes.split_at(body_len);
    mac.verify(body, tag).map_err(|_| ConfigError::Integrity)?;
    let mut r = Reader(body);
    let parse = |r: &mut Reader<'_>| -> Option<ConfigRecord> {
        if &r.take::<4>()? != MAGIC || r.take::<1>()? != [FORMAT] || r.u64()? != group {
            return None;
        }
        let (_writer, _nonce) = (r.u64()?, r.u64()?);
        let (epoch, claimed) = (r.u64()?, r.u64()?);
        let (seq, term) = (r.u64()?, r.u64()?);
        let rec = ConfigRecord {
            epoch,
            claimed,
            seq,
            term,
            voters: r.set()?,
            outgoing: r.set()?,
            learners: r.set()?,
        };
        r.0.is_empty().then_some(rec)
    };
    parse(&mut r).ok_or(ConfigError::Integrity)
}

/// One node's access to its groups' config records.
pub struct ConfigClient {
    blob: Blob,
    cluster: u64,
    mac: MacKey,
    writer: NodeId,
    nonce: u64,
}

impl ConfigClient {
    /// A client of `cluster`'s records (see [`key`]) writing as `writer`; `nonce` starts the writer's sequence of record nonces and
    /// must differ across the writer's restarts (the runtime draws it from `SecureRandom`).
    pub fn new(blob: Blob, cluster: u64, mac: MacKey, writer: NodeId, nonce: u64) -> Self {
        Self {
            blob,
            cluster,
            mac,
            writer,
            nonce,
        }
    }

    /// The group's record and its version, or `None` if none was ever written: one GET.
    pub async fn read(
        &self,
        group: GroupId,
    ) -> Result<Option<(ConfigRecord, Version)>, ConfigError> {
        match self
            .blob
            .get(
                &key(self.cluster, group),
                ByteRange::Full,
                Priority::Foreground,
            )
            .await
        {
            Ok(got) => Ok(Some((decode(&self.mac, group, &got.bytes)?, got.version))),
            Err(BlobError::NotFound) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes `group`'s first record, or reads that of a node that was first, with its version: one
    /// PUT, and one GET if it is refused.
    pub async fn make(
        &mut self,
        group: GroupId,
        record: ConfigRecord,
    ) -> Result<Option<(ConfigRecord, Version)>, ConfigError> {
        match self.cas(group, None, &record).await? {
            Some(version) => Ok(Some((record, version))),
            None => self.read(group).await,
        }
    }

    /// Writes `record` if the object is still at `expected` (`None`: create only): one
    /// conditional PUT, the new version on success, `None` when the condition failed. An
    /// ambiguous write the read-back could not settle is `ConfigError::Blob(Ambiguous)`.
    pub async fn cas(
        &mut self,
        group: GroupId,
        expected: Option<Version>,
        record: &ConfigRecord,
    ) -> Result<Option<Version>, ConfigError> {
        self.nonce = self.nonce.wrapping_add(1);
        let body = encode(&self.mac, group, self.writer, self.nonce, record);
        let k = key(self.cluster, group);
        let r = match expected {
            Some(v) => {
                self.blob
                    .put_if_match(&k, body, v, Priority::Foreground)
                    .await
            }
            None => {
                self.blob
                    .put_if_absent(&k, body, Priority::Foreground)
                    .await
            }
        };
        match r {
            Ok(v) => Ok(Some(v)),
            Err(BlobError::PreconditionFailed) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}
