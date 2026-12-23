//! Key bounds outside sealed sections ([SST format](../../../docs/design/sst-format.md) §9): an
//! id prefix of at most 16 bytes (`db_id ‖ table_id`) in clear, and the rest of the key sealed
//! under its database's range key. Manifest clips, drops and heat hints, and a large database's
//! key range, are stored this way, so no key byte past the ids is ever in clear.

use crate::codec::{Cursor, put_bytes};
use crate::crypt::{Keyring, NONCE_LEN, TAG_LEN};
use crate::entry::MAX_KEY;
use crate::error::{Error, Result};

/// The most key bytes kept in clear: `db_id ‖ table_id`.
pub const MAX_ID: usize = 16;

/// What a sealed bound is for; bound into its associated data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A clip's start.
    ClipStart = 1,
    /// A clip's end.
    ClipEnd = 2,
    /// A drop's start.
    DropStart = 3,
    /// A drop's end.
    DropEnd = 4,
    /// A heat hint's start.
    HeatStart = 5,
    /// A heat hint's end.
    HeatEnd = 6,
    /// A large database's first key in an SST.
    SstStart = 7,
    /// A large database's last key in an SST.
    SstEnd = 8,
    /// The first key of a bucket's part of a search index.
    SearchStart = 9,
    /// The key after the last of a bucket's part of a search index.
    SearchEnd = 10,
}

/// The sealed part of a bound: `key_version ‖ ciphertext ‖ tag ‖ nonce`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    /// The key version it was sealed under.
    pub key_version: u32,
    /// Ciphertext, tag and nonce.
    pub bytes: Vec<u8>,
}

/// A key as the manifest stores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    /// The first `min(len, 16)` bytes of the key, in clear.
    pub id: Vec<u8>,
    /// The rest of the key, sealed; none when the key is at most 16 bytes.
    pub rest: Option<Sealed>,
}

fn aad(db_id: u64, key_version: u32, role: Role, id: &[u8]) -> Vec<u8> {
    let mut a = Vec::with_capacity(4 + 8 + 4 + 1 + id.len());
    a.extend_from_slice(b"PSRG");
    a.extend_from_slice(&db_id.to_be_bytes());
    a.extend_from_slice(&key_version.to_be_bytes());
    a.push(role as u8);
    a.extend_from_slice(id);
    a
}

/// The database a key belongs to: its first eight bytes, big-endian.
pub fn db_of(key: &[u8]) -> Option<u64> {
    key.get(..8)
        .map(|b| u64::from_be_bytes(b.try_into().expect("eight bytes")))
}

impl Bound {
    /// A bound for `key` in `role`, sealing what lies past the ids. Seal once, when the bound is
    /// created; later encodes carry the sealed bytes.
    pub fn seal(key: &[u8], role: Role, keys: &dyn Keyring) -> Result<Bound> {
        if key.len() > MAX_KEY {
            return Err(Error::TooLarge("a key over 8 KiB"));
        }
        let split = key.len().min(MAX_ID);
        let id = key[..split].to_vec();
        if split == key.len() {
            return Ok(Bound { id, rest: None });
        }
        let db = db_of(key).expect("a key past 16 bytes has a database");
        let v = keys.current_version(db)?;
        let mut buf = key[split..].to_vec();
        let (nonce, tag) = keys
            .range_cipher(db, v)?
            .seal(&aad(db, v, role, &id), &mut buf)?;
        buf.extend_from_slice(&tag);
        buf.extend_from_slice(&nonce);
        Ok(Bound {
            id,
            rest: Some(Sealed {
                key_version: v,
                bytes: buf,
            }),
        })
    }

    /// The whole key, opening the sealed rest under its database's key.
    pub fn open(&self, role: Role, keys: &dyn Keyring) -> Result<Vec<u8>> {
        let Some(s) = &self.rest else {
            return Ok(self.id.clone());
        };
        let db = db_of(&self.id).ok_or(Error::Corrupt("sealed bound without a database"))?;
        let n = s.bytes.len() - NONCE_LEN;
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&s.bytes[n..]);
        let mut buf = s.bytes[..n].to_vec();
        let len = keys.range_cipher(db, s.key_version)?.open(
            &nonce,
            &aad(db, s.key_version, role, &self.id),
            &mut buf,
        )?;
        buf.truncate(len);
        let mut key = self.id.clone();
        key.extend_from_slice(&buf);
        Ok(key)
    }

    /// Appends `id: bytes ‖ has_rest: u8 ‖ [key_version: u32 ‖ rest: bytes]`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_bytes(out, &self.id);
        match &self.rest {
            None => out.push(0),
            Some(s) => {
                out.push(1);
                out.extend_from_slice(&s.key_version.to_le_bytes());
                put_bytes(out, &s.bytes);
            }
        }
    }

    /// Decodes a bound.
    pub fn decode(c: &mut Cursor<'_>) -> Result<Bound> {
        let id = c.bytes(MAX_ID)?.to_vec();
        let rest = match c.u8()? {
            0 => None,
            1 => {
                if id.len() != MAX_ID {
                    return Err(Error::Corrupt("sealed bound after a short id"));
                }
                let key_version = c.u32()?;
                let bytes = c.bytes(MAX_KEY + TAG_LEN + NONCE_LEN)?.to_vec();
                if bytes.len() < TAG_LEN + NONCE_LEN + 1 {
                    return Err(Error::Corrupt("sealed bound too short"));
                }
                Some(Sealed { key_version, bytes })
            }
            _ => return Err(Error::Corrupt("bound flag")),
        };
        Ok(Bound { id, rest })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestKeys;

    #[test]
    fn bounds_keep_ids_clear_and_seal_the_rest() {
        let keys = TestKeys::new();
        let mut key = 5u64.to_be_bytes().to_vec();
        key.extend_from_slice(b"table-01secret-primary-key");
        let b = Bound::seal(&key, Role::ClipStart, &keys).unwrap();
        assert_eq!(b.id, key[..16]);
        let s = b.rest.as_ref().unwrap();
        assert!(!s.bytes.windows(6).any(|w| w == b"secret"));
        assert_eq!(b.open(Role::ClipStart, &keys).unwrap(), key);
        assert!(b.open(Role::ClipEnd, &keys).is_err(), "role is bound");
        let mut out = Vec::new();
        b.encode(&mut out);
        let back = Bound::decode(&mut Cursor::new(&out)).unwrap();
        assert_eq!(back, b);
        keys.revoke(5);
        assert!(matches!(
            b.open(Role::ClipStart, &keys),
            Err(Error::Revoked(5))
        ));
        let short = Bound::seal(&key[..12], Role::DropEnd, &keys).unwrap();
        assert!(short.rest.is_none());
        assert_eq!(short.open(Role::DropEnd, &keys).unwrap(), key[..12]);
    }

    #[test]
    fn decode_refuses_bad_flags_and_short_seals() {
        let mut out = Vec::new();
        put_bytes(&mut out, b"ab");
        out.push(2);
        assert!(Bound::decode(&mut Cursor::new(&out)).is_err());
        let mut out = Vec::new();
        put_bytes(&mut out, b"ab");
        out.push(1);
        assert!(Bound::decode(&mut Cursor::new(&out)).is_err());
        let mut out = Vec::new();
        put_bytes(&mut out, &[0u8; 16]);
        out.push(1);
        out.extend_from_slice(&1u32.to_le_bytes());
        put_bytes(&mut out, &[0u8; 4]);
        assert!(Bound::decode(&mut Cursor::new(&out)).is_err());
        assert_eq!(db_of(b"short"), None);
    }
}
