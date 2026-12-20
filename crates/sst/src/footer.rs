//! The object's fixed ends: the header (magic, version) and the footer that names the
//! directory ([SST format](../../../docs/design/sst-format.md) §7).

use crate::codec::{self, Cursor};
use crate::error::{Error, Result};
use crate::index::Handle;
use crate::meta::{FOOTER_LEN, FORMAT_VERSION, HEADER_LEN, MAGIC};

/// The header: magic, version, zero.
pub fn header() -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..8].copy_from_slice(MAGIC);
    h[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    h
}

/// The footer: the directory's handle, the object's length, the version, a CRC32C, the magic.
pub fn footer(top: Handle, object_len: u64) -> [u8; FOOTER_LEN] {
    let mut f = [0u8; FOOTER_LEN];
    f[..8].copy_from_slice(&top.offset.to_le_bytes());
    f[8..12].copy_from_slice(&top.len.to_le_bytes());
    f[12..20].copy_from_slice(&object_len.to_le_bytes());
    f[20..24].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    let crc = codec::crc32c(&[&f[..24]]);
    f[24..28].copy_from_slice(&crc.to_le_bytes());
    f[28..].copy_from_slice(MAGIC);
    f
}

/// Decodes and checks a footer: returns the directory handle and the object length.
pub fn parse_footer(f: &[u8]) -> Result<(Handle, u64)> {
    if f.len() != FOOTER_LEN || &f[28..] != MAGIC {
        return Err(Error::Corrupt("footer magic"));
    }
    let mut c = Cursor::new(f);
    let top = Handle::decode(&mut c)?;
    let object_len = c.u64()?;
    let version = c.u32()?;
    if codec::crc32c(&[&f[..24]]) != c.u32()? {
        return Err(Error::Checksum);
    }
    if version != FORMAT_VERSION {
        return Err(Error::Corrupt("unknown format version"));
    }
    let end = top
        .offset
        .checked_add(u64::from(top.len))
        .and_then(|e| e.checked_add(FOOTER_LEN as u64));
    if end != Some(object_len) || top.offset < HEADER_LEN as u64 {
        return Err(Error::Corrupt("footer handle"));
    }
    Ok((top, object_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footers_check_magic_crc_version_and_handle() {
        let top = Handle {
            offset: 100,
            len: 50,
        };
        let f = footer(top, 186);
        assert_eq!(parse_footer(&f).unwrap(), (top, 186));
        assert_eq!(&header()[..8], MAGIC);
        let mut bad = f;
        bad[30] ^= 1;
        assert!(parse_footer(&bad).is_err());
        let mut bad = f;
        bad[2] ^= 1;
        assert!(matches!(parse_footer(&bad), Err(Error::Checksum)));
        assert!(parse_footer(&footer(top, 187)).is_err());
        assert!(
            parse_footer(&footer(
                Handle {
                    offset: 4,
                    len: 146
                },
                186
            ))
            .is_err()
        );
        assert!(parse_footer(&f[1..]).is_err());
    }
}
