//! Sealed sections ([SST format](../../../docs/design/sst-format.md) §2, decision OQ-48): every
//! data block, index partition, filter partition and database section is compressed, then
//! sealed under its own database's SST key, then CRC32C'd over the ciphertext.
//!
//! This crate does no cryptography itself: a [`Keyring`] supplied by the caller (backed by
//! `pscale-crypto`) hands out a [`Cipher`] per (database, key version, SST), and AES-256-GCM
//! with a module-generated nonce runs behind it.

use crate::codec::{self, Codec, Cursor, crc32c};
use crate::error::{Error, Result};
use crate::{block, index};
use std::sync::Arc;

/// Bytes in a GCM nonce.
pub const NONCE_LEN: usize = 12;
/// Bytes in a GCM tag.
pub const TAG_LEN: usize = 16;
/// Bytes after a sealed section's ciphertext: tag, nonce and CRC32C.
pub const SEALED_TRAILER: usize = TAG_LEN + NONCE_LEN + 4;
/// Bytes of a section's associated data.
pub const AAD_LEN: usize = 45;
/// The format of search packs (decision OQ-72), which an SST format leaves as it is.
pub const PACK_FORMAT: u32 = 1;
/// Bytes of a directory MAC (HMAC-SHA-256, truncated).
pub const MAC_LEN: usize = 16;

/// What a sealed section is; bound into its associated data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind {
    /// A data block.
    Block = 1,
    /// An index partition.
    Index = 2,
    /// A filter partition.
    Filter = 3,
    /// A database section.
    Database = 4,
    /// A block of a search pack (decision OQ-72), whose id stands for the SST's.
    Search = 5,
}

impl SectionKind {
    /// For a section whose page holds heads made on decoding: how many bytes they take.
    fn room(self) -> Option<fn(&[u8]) -> usize> {
        match self {
            SectionKind::Block => Some(block::room),
            SectionKind::Index => Some(index::room),
            SectionKind::Filter | SectionKind::Database | SectionKind::Search => None,
        }
    }

    /// Makes the heads of the section in the first `stored` bytes of `page`, if it has any.
    pub(crate) fn fill(self, page: &mut [u8], stored: usize) -> Result<()> {
        match self {
            SectionKind::Block => block::fill(page, stored),
            SectionKind::Index => index::fill(page, stored),
            SectionKind::Filter | SectionKind::Database | SectionKind::Search => Ok(()),
        }
    }
}

/// An AEAD under one key. Sealing draws its nonce inside the crypto module (the only
/// FIPS-approved GCM sealing) and returns it with the tag.
pub trait Cipher: Send + Sync {
    /// Encrypts `buf` in place under `aad`; returns the nonce and the tag.
    fn seal(&self, aad: &[u8], buf: &mut [u8]) -> Result<([u8; NONCE_LEN], [u8; TAG_LEN])>;

    /// Decrypts `sealed` (ciphertext then tag) in place when the tag verifies; returns the
    /// plaintext length. On failure the bytes must not be used.
    fn open(&self, nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &mut [u8]) -> Result<usize>;
}

/// The keys an SST reader or writer may use. A key that is revoked, disabled or unknown is
/// [`Error::Revoked`], never a corruption.
pub trait Keyring: Send + Sync {
    /// The key version new SSTs of `db_id` are sealed under.
    fn current_version(&self, db_id: u64) -> Result<u32>;

    /// The cipher under `sst_key(DEK of db_id at key_version, sst_id)`.
    fn sst_cipher(&self, db_id: u64, key_version: u32, sst_id: u128) -> Result<Arc<dyn Cipher>>;

    /// The cipher under `HKDF(DEK of db_id at key_version, "range")`, for manifest key bounds.
    fn range_cipher(&self, db_id: u64, key_version: u32) -> Result<Arc<dyn Cipher>>;

    /// HMAC-SHA-256, truncated to 16 bytes, of a directory payload under
    /// `HKDF(bucket key, "sst-dir" ‖ sst_id)`.
    fn directory_mac(&self, sst_id: u128, payload: &[u8]) -> Result<[u8; MAC_LEN]>;
}

/// Where a section belongs; the associated data its seal binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// The SST.
    pub sst_id: u128,
    /// The section's database.
    pub db_id: u64,
    /// The database's key version.
    pub key_version: u32,
    /// The section's kind.
    pub kind: SectionKind,
    /// The section's offset in the object.
    pub offset: u64,
}

impl Place {
    /// `"PSST" ‖ version ‖ sst_id ‖ db_id ‖ key_version ‖ kind ‖ offset`, big-endian; a search
    /// pack's begins with `"PSPK"` and its own version.
    pub fn aad(&self) -> [u8; AAD_LEN] {
        let mut a = [0u8; AAD_LEN];
        let (magic, version) = match self.kind {
            SectionKind::Search => (b"PSPK", PACK_FORMAT),
            _ => (b"PSST", crate::meta::FORMAT_VERSION),
        };
        a[..4].copy_from_slice(magic);
        a[4..8].copy_from_slice(&version.to_be_bytes());
        a[8..24].copy_from_slice(&self.sst_id.to_be_bytes());
        a[24..32].copy_from_slice(&self.db_id.to_be_bytes());
        a[32..36].copy_from_slice(&self.key_version.to_be_bytes());
        a[36] = self.kind as u8;
        a[37..45].copy_from_slice(&self.offset.to_be_bytes());
        a
    }
}

/// Receives a section's compressed plaintext before it is sealed (the content digest).
pub type PlainSink<'a> = &'a mut dyn FnMut(&[u8]);

/// Seals `payload` as a section appended to `out`: compressed with `codec` when that saves at
/// least 1/8, then encrypted under `cipher` bound to `place`, then CRC32C'd. `digest`, if any,
/// sees the compressed plaintext (`payload ‖ codec`, and of a block or an index partition the
/// `room` its page needs) before it is sealed. `scratch` is reused.
pub fn seal_section(
    out: &mut Vec<u8>,
    payload: &[u8],
    codec: Codec,
    scratch: &mut codec::Scratch,
    cipher: &dyn Cipher,
    place: &Place,
    digest: Option<PlainSink<'_>>,
) -> Result<()> {
    let start = out.len();
    codec::compress(out, payload, codec, scratch);
    if let Some(room) = place.kind.room() {
        out.extend_from_slice(&(room(payload) as u32).to_le_bytes());
    }
    if let Some(d) = digest {
        d(&out[start..]);
    }
    let (nonce, tag) = cipher.seal(&place.aad(), &mut out[start..])?;
    out.extend_from_slice(&tag);
    out.extend_from_slice(&nonce);
    let crc = crc32c(&[&out[start..]]);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(())
}

/// True when a sealed section's CRC32C matches: the integrity check a cache runs without a key.
pub fn crc_ok(env: &[u8]) -> bool {
    env.len() > SEALED_TRAILER && {
        let (body, crc) = env.split_at(env.len() - 4);
        crc32c(&[body]) == u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]])
    }
}

/// Opens a sealed section in place: `buf` holds its stored bytes, CRC first, then the tag under
/// `cipher` and `place`. Returns `n`: `buf[..n]` is the plaintext, for [`Payload::of_section`]. On an error
/// the bytes must not be used.
pub fn open_in_place(buf: &mut [u8], cipher: &dyn Cipher, place: &Place) -> Result<usize> {
    if buf.len() > SEALED_TRAILER && !crc_ok(buf) {
        return Err(Error::Checksum);
    }
    open_checked_in_place(buf, cipher, place)
}

/// [`open_in_place`] for bytes that [`crc_ok`] has seen, as whoever fetched them had it look:
/// the tag still tells any change, though not a damaged section from a wrong key.
pub fn open_checked_in_place(buf: &mut [u8], cipher: &dyn Cipher, place: &Place) -> Result<usize> {
    if buf.len() < SEALED_TRAILER + 1 {
        return Err(Error::Corrupt("sealed section shorter than its trailer"));
    }
    let sealed_len = buf.len() - NONCE_LEN - 4;
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&buf[sealed_len..sealed_len + NONCE_LEN]);
    let n = cipher.open(&nonce, &place.aad(), &mut buf[..sealed_len])?;
    if n == 0 || n > sealed_len {
        return Err(Error::Corrupt("empty section"));
    }
    Ok(n)
}

/// What an opened section's plaintext holds: its codec, the payload's decoded length, where the
/// stored payload lies (after a compressed payload's length varint), and what its page needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Payload {
    /// The codec byte.
    pub codec: Codec,
    /// Bytes the payload decodes to.
    pub len: usize,
    /// Bytes the section's page is longer than that, for heads.
    pub room: usize,
    at: usize,
    end: usize,
}

impl Payload {
    /// Reads the plaintext of a section of `kind`, refusing a payload that decodes past `max`.
    pub fn of_section(kind: SectionKind, plain: &[u8], max: usize) -> Result<Payload> {
        if kind.room().is_none() {
            return Payload::of(plain, max);
        }
        let Some((plain, room)) = plain.split_last_chunk() else {
            return Err(Error::Corrupt("section shorter than its room"));
        };
        let p = Payload::of(plain, max)?;
        let room = u32::from_le_bytes(*room) as usize;
        // Heads are fewer bytes than what they are of.
        if room > p.len {
            return Err(Error::Corrupt("section room"));
        }
        Ok(Payload { room, ..p })
    }

    /// Reads `plain` (`payload ‖ codec`), refusing a payload that decodes past `max`.
    pub fn of(plain: &[u8], max: usize) -> Result<Payload> {
        let Some((&codec, body)) = plain.split_last() else {
            return Err(Error::Corrupt("empty section"));
        };
        let (codec, end) = (Codec::from_byte(codec)?, body.len());
        let (len, at) = match codec {
            Codec::None if end > max => return Err(Error::TooLarge("section payload")),
            Codec::None => (end, 0),
            _ => {
                let mut cur = Cursor::new(body);
                (cur.len(max)?, cur.pos())
            }
        };
        Ok(Payload {
            codec,
            len,
            room: 0,
            at,
            end,
        })
    }

    /// Workspace bytes [`Payload::write`] needs: a zstd decoding context, else none.
    pub fn work(&self) -> usize {
        match self.codec {
            Codec::Zstd => crate::static_zstd::workspace_len(),
            _ => 0,
        }
    }

    /// Writes the payload of `plain` (as [`Payload::of`] read it) into `dst`, of
    /// [`Payload::len`] bytes: copied, or decompressed, zstd on a context over `work`
    /// ([`Payload::work`] bytes), so nothing it decodes reaches the heap.
    pub fn write(&self, plain: &[u8], dst: &mut [u8], work: &mut [u8]) -> Result<()> {
        self.write_to(plain, dst, work, None)
    }

    /// [`Payload::write`], decoding zstd on `kept` when given (then `work` may be empty).
    pub fn write_to(
        &self,
        plain: &[u8],
        dst: &mut [u8],
        work: &mut [u8],
        kept: Option<&mut crate::static_zstd::Decoder<'_>>,
    ) -> Result<()> {
        let body = &plain[..self.end];
        match (self.codec, kept) {
            (Codec::None, _) => {
                dst.copy_from_slice(body);
                Ok(())
            }
            (Codec::Zstd, Some(d)) => d.decompress(&body[self.at..], dst),
            (Codec::Zstd, None) => crate::static_zstd::decompress(&body[self.at..], dst, work),
            (c, _) => codec::decompress_into(c, &body[self.at..], dst),
        }
    }
}

/// Opens a sealed section onto the heap: CRC, then the tag under `cipher` and `place`, then the
/// codec, refusing a payload larger than `max`. Returns the payload, without heads. Readers decode
/// into a [`crate::source::Out`] instead; this is for tools and tests.
pub fn open_section(env: &[u8], max: usize, cipher: &dyn Cipher, place: &Place) -> Result<Vec<u8>> {
    let mut buf = env.to_vec();
    let n = open_in_place(&mut buf, cipher, place)?;
    let p = Payload::of_section(place.kind, &buf[..n], max)?;
    let mut out = vec![0u8; p.len];
    p.write(&buf[..n], &mut out, &mut vec![0u8; p.work()])?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestKeys;

    fn place(offset: u64) -> Place {
        Place {
            sst_id: 7,
            db_id: 3,
            key_version: 1,
            kind: SectionKind::Block,
            offset,
        }
    }

    #[test]
    fn sections_round_trip_and_refuse_any_flip_or_move() {
        let keys = TestKeys::new();
        let c = keys.sst_cipher(3, 1, 7).unwrap();
        let payload: Vec<u8> = (0..3000u32).map(|i| (i % 11) as u8).collect();
        for codec in [Codec::None, Codec::Lz4, Codec::Zstd] {
            let mut env = Vec::new();
            seal_section(
                &mut env,
                &payload,
                codec,
                &mut codec::Scratch::default(),
                &*c,
                &place(100),
                None,
            )
            .unwrap();
            assert!(crc_ok(&env));
            assert_eq!(
                open_section(&env, 1 << 20, &*c, &place(100)).unwrap(),
                payload
            );
            assert!(
                open_section(&env, 1 << 20, &*c, &place(101)).is_err(),
                "moved"
            );
            let other = keys.sst_cipher(4, 1, 7).unwrap();
            assert!(
                open_section(&env, 1 << 20, &*other, &place(100)).is_err(),
                "other key"
            );
            for i in 0..env.len() {
                let mut bad = env.clone();
                bad[i] ^= 0x04;
                assert!(
                    open_section(&bad, 1 << 20, &*c, &place(100)).is_err(),
                    "flip at {i}"
                );
            }
        }
        assert!(open_section(&[0; 8], 10, &*c, &place(0)).is_err());
    }

    #[test]
    fn a_valid_crc_over_a_forged_body_still_fails_its_tag() {
        let keys = TestKeys::new();
        let c = keys.sst_cipher(3, 1, 7).unwrap();
        let mut env = Vec::new();
        seal_section(
            &mut env,
            b"hello world",
            Codec::None,
            &mut codec::Scratch::default(),
            &*c,
            &place(0),
            None,
        )
        .unwrap();
        let n = env.len();
        env[0] ^= 1;
        let crc = crc32c(&[&env[..n - 4]]);
        env[n - 4..].copy_from_slice(&crc.to_le_bytes());
        assert!(crc_ok(&env));
        assert!(matches!(
            open_section(&env, 100, &*c, &place(0)),
            Err(Error::Crypto)
        ));
    }

    #[test]
    fn oversized_payloads_are_refused() {
        let keys = TestKeys::new();
        let c = keys.sst_cipher(3, 1, 7).unwrap();
        for codec in [Codec::None, Codec::Lz4] {
            let mut env = Vec::new();
            seal_section(
                &mut env,
                &[0u8; 4000],
                codec,
                &mut codec::Scratch::default(),
                &*c,
                &place(0),
                None,
            )
            .unwrap();
            assert!(open_section(&env, 100, &*c, &place(0)).is_err());
        }
    }

    #[test]
    fn a_payload_fills_its_bounds_and_no_more() {
        let of = |kind, len: usize, room: Option<u32>, max| {
            let mut plain = vec![1; len];
            plain.push(Codec::None as u8);
            plain.extend(room.iter().flat_map(|r| r.to_le_bytes()));
            let p = Payload::of_section(kind, &plain, max);
            p.ok().map(|p| (p.len, p.room))
        };
        let (block, filter) = (SectionKind::Block, SectionKind::Filter);
        assert_eq!(of(filter, 9, None, 9), Some((9, 0)));
        assert_eq!(of(filter, 9, None, 8), None);
        assert_eq!(of(block, 9, Some(9), 9), Some((9, 9)));
        assert_eq!(of(block, 9, Some(10), 100), None, "more heads than keys");
        assert_eq!(of(block, 9, Some(1), 100), Some((9, 1)));
        assert!(Payload::of_section(block, &[0; 3], 9).is_err());
    }
}
