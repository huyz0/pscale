//! Records sealed above the log engine (AC-13, security §3.2): each database's records of a
//! window as one segment under `log_key(DEK of the database, group, term, index)`, the same for
//! a run of [`LOG_RUN`] entries, with a
//! nonce the crypto module chose, stored beside it, and associated data binding where it
//! belongs. One seal per database per window, not per record: the module's nonce draw costs
//! more than sealing a small record.
//!
//! An entry's payload is `version u8 | segments u32 | segment*`, each segment
//! `db u64 | records u32 | len u32 | nonce [12] | ciphertext [len] | tag [16]`, the plaintext
//! `(ordinal u32 | rlen u32 | bytes [rlen])*` in rising ordinal (the record's position in the
//! window), integers big-endian. Segments are in rising database order. The associated data is
//! `"pscale-log" | group | term | index | db | segment`, so a segment moved to another group,
//! entry, database or position fails to open.

use std::collections::BTreeMap;

use pscale_crypto::{Aead, Key, LOG_RUN, NONCE_LEN, Nonce, TAG_LEN, log_key};
use pscale_raft::{Index, Term};

/// The payload format this code writes.
pub const VERSION: u8 = 3;
const HEADER: usize = 1 + 4;
const SEGMENT_OVERHEAD: usize = 8 + 4 + 4 + NONCE_LEN + TAG_LEN;
const RECORD_OVERHEAD: usize = 4 + 4;
const AAD_LABEL: &[u8] = b"pscale-log";
const AAD_LEN: usize = 10 + 8 * 4 + 4;

/// Where the keys come from: each database's DEK and a cipher under a derived key. Production
/// builds ciphers through the crypto module's own nonces; simulation through seeded ones.
pub trait Ciphers {
    /// The cipher type.
    type Aead: Aead;
    /// The current DEK of `db`, or `None` when the database is unknown or its key revoked.
    fn dek(&self, db: u64) -> Option<Key>;
    /// Whether `db`'s key was revoked (crypto-shredded), as against not known here yet: a
    /// committed segment of a revoked database is skipped, one of an unknown database stops
    /// the group, since its records may exist nowhere else yet.
    fn revoked(&self, db: u64) -> bool;
    /// A cipher under `key`.
    fn aead(&mut self, key: &Key) -> Self::Aead;
}

/// Why a record could not be sealed or opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealError {
    /// No DEK for this database: unknown here, or revoked.
    NoKey(u64),
    /// The database's key was revoked: what was sealed under it is shredded.
    Revoked(u64),
    /// The payload is not a sealed window of this format.
    Malformed,
    /// A segment failed to authenticate: moved, altered or sealed under another key.
    Auth {
        /// The segment's position in the entry.
        segment: u32,
    },
    /// The crypto module refused to seal.
    Crypto,
}

/// The payload size of a window of `count` records of `plaintext` bytes in all, over
/// `databases` distinct databases.
pub fn sealed_len(databases: usize, count: usize, plaintext: usize) -> usize {
    HEADER + databases * SEGMENT_OVERHEAD + count * RECORD_OVERHEAD + plaintext
}

fn aad(group: u64, term: Term, index: Index, db: u64, segment: u32) -> [u8; AAD_LEN] {
    let mut a = [0u8; AAD_LEN];
    a[..10].copy_from_slice(AAD_LABEL);
    a[10..18].copy_from_slice(&group.to_be_bytes());
    a[18..26].copy_from_slice(&term.to_be_bytes());
    a[26..34].copy_from_slice(&index.to_be_bytes());
    a[34..42].copy_from_slice(&db.to_be_bytes());
    a[42..46].copy_from_slice(&segment.to_be_bytes());
    a
}

/// Databases whose last cipher a sealer keeps: as many as a group has at most.
const CACHED: usize = 1024;

/// The cipher last used for a database, and what its key was derived from.
struct Cached<A> {
    dek: Key,
    /// The group, the term and the run of the entry.
    place: (u64, Term, Index),
    aead: A,
}

/// Seals windows and opens entries: one seal per database per entry, and one key derivation per
/// database per run of entries. Reused across entries: its scratch keeps its capacity.
pub struct Sealer<C: Ciphers> {
    ciphers: C,
    cached: BTreeMap<u64, Cached<C::Aead>>,
    scratch: Vec<u8>,
    /// A window's records as (database, ordinal), sorted into segments.
    order: Vec<(u64, u32)>,
    /// The segments of the last opened entry whose database has no key, and their databases.
    skipped: Vec<u32>,
    parked: Vec<u64>,
}

impl<C: Ciphers> Sealer<C> {
    /// A sealer over `ciphers`.
    pub fn new(ciphers: C) -> Self {
        Self {
            ciphers,
            cached: BTreeMap::new(),
            scratch: Vec::new(),
            order: Vec::new(),
            skipped: Vec::new(),
            parked: Vec::new(),
        }
    }

    /// The key source, to add or revoke keys.
    pub fn ciphers_mut(&mut self) -> &mut C {
        &mut self.ciphers
    }

    /// Whether every database of `dbs` has a key now.
    pub fn has_keys(&self, mut dbs: impl Iterator<Item = u64>) -> Result<(), SealError> {
        dbs.try_for_each(|db| match self.ciphers.dek(db) {
            Some(_) => Ok(()),
            None => Err(SealError::NoKey(db)),
        })
    }

    /// The cipher of `db` for an entry. The key source is asked each time, so a revoked or
    /// changed key takes effect at the next entry.
    fn cipher(
        &mut self,
        group: u64,
        term: Term,
        index: Index,
        db: u64,
    ) -> Result<&mut C::Aead, SealError> {
        let Some(dek) = self.ciphers.dek(db) else {
            self.cached.remove(&db);
            return Err(if self.ciphers.revoked(db) {
                SealError::Revoked(db)
            } else {
                SealError::NoKey(db)
            });
        };
        let place = (group, term, index / LOG_RUN);
        let kept = self.cached.get(&db);
        if !kept.is_some_and(|c| c.place == place && c.dek == dek) {
            if self.cached.len() >= CACHED {
                self.cached.clear();
            }
            let aead = self.ciphers.aead(&log_key(&dek, group, term, index));
            self.cached.insert(db, Cached { dek, place, aead });
        }
        let c = self.cached.get_mut(&db).expect("kept or just inserted");
        Ok(&mut c.aead)
    }

    /// Seals the window's `count` records, `record(ordinal)` giving each one's database and
    /// plaintext, as entry `index` of `group` in `term`, appending the payload to `out`. On an
    /// error `out` is left as it was.
    pub fn seal<'a>(
        &mut self,
        group: u64,
        term: Term,
        index: Index,
        count: usize,
        record: impl Fn(u32) -> (u64, &'a [u8]),
        out: &mut Vec<u8>,
    ) -> Result<(), SealError> {
        let n = u32::try_from(count).map_err(|_| SealError::Malformed)?;
        let start = out.len();
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.extend((0..n).map(|o| (record(o).0, o)));
        order.sort_unstable();
        // Reserve the payload's exact size: a buffer sealed into from empty is full, so it
        // becomes the entry's bytes without a copy.
        let dbs = order.chunk_by(|a, b| a.0 == b.0).count();
        let plain: usize = (0..n).map(|o| record(o).1.len()).sum();
        out.reserve_exact(sealed_len(dbs, count, plain));
        let r = self.seal_segments(group, term, index, &order, &record, out);
        self.order = order;
        if r.is_err() {
            out.truncate(start);
        }
        r
    }

    fn seal_segments<'a>(
        &mut self,
        group: u64,
        term: Term,
        index: Index,
        order: &[(u64, u32)],
        record: &impl Fn(u32) -> (u64, &'a [u8]),
        out: &mut Vec<u8>,
    ) -> Result<(), SealError> {
        out.push(VERSION);
        let count_at = out.len();
        out.extend_from_slice(&[0; 4]);
        let mut segments = 0u32;
        for run in order.chunk_by(|a, b| a.0 == b.0) {
            let db = run[0].0;
            let aead = self.cipher(group, term, index, db)?;
            out.extend_from_slice(&db.to_be_bytes());
            out.extend_from_slice(&(run.len() as u32).to_be_bytes());
            let len_at = out.len();
            out.extend_from_slice(&[0; 4 + NONCE_LEN]);
            let body = out.len();
            for &(_, o) in run {
                let plain = record(o).1;
                let rlen = u32::try_from(plain.len()).map_err(|_| SealError::Malformed)?;
                out.extend_from_slice(&o.to_be_bytes());
                out.extend_from_slice(&rlen.to_be_bytes());
                out.extend_from_slice(plain);
            }
            let len = u32::try_from(out.len() - body).map_err(|_| SealError::Malformed)?;
            let a = aad(group, term, index, db, segments);
            let (nonce, tag) = aead
                .seal(&a, &mut out[body..])
                .map_err(|_| SealError::Crypto)?;
            out[len_at..len_at + 4].copy_from_slice(&len.to_be_bytes());
            out[len_at + 4..body].copy_from_slice(nonce.as_bytes());
            out.extend_from_slice(&tag);
            segments += 1;
        }
        out[count_at..count_at + 4].copy_from_slice(&segments.to_be_bytes());
        Ok(())
    }

    /// Calls `f(ordinal)` for a window's records in the order [`Self::open`] hands them out
    /// (database by database, each in window order), given each record's database in window
    /// order: a leader applies its own windows from their plaintext in the followers' order.
    pub fn apply_order(&mut self, dbs: impl Iterator<Item = u64>, mut f: impl FnMut(u32)) {
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.extend(dbs.zip(0u32..));
        order.sort_unstable();
        for &(_, o) in &order {
            f(o);
        }
        self.order = order;
    }

    /// The databases whose segments the last [`Self::open`] skipped for want of a key.
    pub fn parked(&self) -> &[u64] {
        &self.parked
    }

    /// Opens entry `index` of `group` in `term`, calling `f(db, ordinal, plaintext)` for each
    /// record, segment by segment. Every segment is authenticated before any record is handed
    /// out, except the segment of a database whose key is revoked: it is skipped, and
    /// [`Self::parked`] lists its database, while the rest of the entry opens.
    pub fn open(
        &mut self,
        group: u64,
        term: Term,
        index: Index,
        payload: &[u8],
        mut f: impl FnMut(u64, u32, &[u8]),
    ) -> Result<(), SealError> {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        scratch.extend_from_slice(payload);
        self.skipped.clear();
        self.parked.clear();
        let r = self.open_in(group, term, index, &mut scratch);
        if r.is_ok() {
            for_each_record(&scratch, &self.skipped, &mut f);
        } else {
            self.parked.clear();
        }
        self.scratch = scratch;
        r
    }

    fn open_in(
        &mut self,
        group: u64,
        term: Term,
        index: Index,
        buf: &mut [u8],
    ) -> Result<(), SealError> {
        if buf.len() < HEADER || buf[0] != VERSION {
            return Err(SealError::Malformed);
        }
        let segments = u32::from_be_bytes(buf[1..5].try_into().expect("4 bytes"));
        let mut at = HEADER;
        for segment in 0..segments {
            let rest = &buf[at..];
            if rest.len() < SEGMENT_OVERHEAD {
                return Err(SealError::Malformed);
            }
            let db = u64::from_be_bytes(rest[..8].try_into().expect("8 bytes"));
            let records = u32::from_be_bytes(rest[8..12].try_into().expect("4 bytes"));
            let len = u32::from_be_bytes(rest[12..16].try_into().expect("4 bytes")) as usize;
            let end = at + SEGMENT_OVERHEAD + len;
            if end > buf.len() {
                return Err(SealError::Malformed);
            }
            let mut n = [0u8; NONCE_LEN];
            n.copy_from_slice(&rest[16..16 + NONCE_LEN]);
            let aead = match self.cipher(group, term, index, db) {
                Ok(a) => a,
                Err(SealError::Revoked(_)) => {
                    self.skipped.push(segment);
                    self.parked.push(db);
                    at = end;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let a = aad(group, term, index, db, segment);
            let body = &mut buf[at + 16 + NONCE_LEN..end];
            aead.open(Nonce::from_bytes(n), &a, body)
                .map_err(|_| SealError::Auth { segment })?;
            if !records_fit(&body[..len], records) {
                return Err(SealError::Malformed);
            }
            at = end;
        }
        if at != buf.len() {
            return Err(SealError::Malformed);
        }
        Ok(())
    }
}

/// Whether an opened segment body holds exactly `records` records.
fn records_fit(mut body: &[u8], records: u32) -> bool {
    for _ in 0..records {
        if body.len() < RECORD_OVERHEAD {
            return false;
        }
        let rlen = u32::from_be_bytes(body[4..8].try_into().expect("4 bytes")) as usize;
        let Some(rest) = body.get(RECORD_OVERHEAD + rlen..) else {
            return false;
        };
        body = rest;
    }
    body.is_empty()
}

/// Walks a payload already checked by `open_in`, but for the `skipped` segments:
/// `f(db, ordinal, plaintext)`.
fn for_each_record(buf: &[u8], skipped: &[u32], f: &mut impl FnMut(u64, u32, &[u8])) {
    let segments = u32::from_be_bytes(buf[1..5].try_into().expect("4 bytes"));
    let mut at = HEADER;
    for segment in 0..segments {
        let len = u32::from_be_bytes(buf[at + 12..at + 16].try_into().expect("4 bytes")) as usize;
        if skipped.contains(&segment) {
            at += SEGMENT_OVERHEAD + len;
            continue;
        }
        let db = u64::from_be_bytes(buf[at..at + 8].try_into().expect("8 bytes"));
        let records = u32::from_be_bytes(buf[at + 8..at + 12].try_into().expect("4 bytes"));
        let mut r = at + 16 + NONCE_LEN;
        for _ in 0..records {
            let o = u32::from_be_bytes(buf[r..r + 4].try_into().expect("4 bytes"));
            let rlen = u32::from_be_bytes(buf[r + 4..r + 8].try_into().expect("4 bytes")) as usize;
            f(db, o, &buf[r + RECORD_OVERHEAD..r + RECORD_OVERHEAD + rlen]);
            r += RECORD_OVERHEAD + rlen;
        }
        at += SEGMENT_OVERHEAD + len;
    }
}
