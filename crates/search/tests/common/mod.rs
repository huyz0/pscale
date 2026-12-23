//! Shared helpers: segments of made-up files, and reading one back from its pack.
#![allow(dead_code)]

use pscale_search::pack::{Opener, Placed};
use pscale_search::{Keyring, Result};

pub mod testkit {
    use pscale_sst as sst;
    include!("../../../sst/src/testkit.rs");
}
pub use testkit::TestKeys;

/// Files by name.
pub type Files = Vec<(String, Vec<u8>)>;

/// `n` bytes that differ by `seed` and place.
pub fn bytes(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// The borrowed form a writer takes.
pub fn borrowed(files: &Files) -> Vec<(&str, &[u8])> {
    files.iter().map(|(n, b)| (&**n, &**b)).collect()
}

/// The plaintext of the segment of `db` at `at`, from its pack's `object`.
pub fn plain(object: &[u8], db: u64, at: &Placed, keys: &dyn Keyring) -> Result<Vec<u8>> {
    let opener = Opener::new(at.pack, db, at.key_version, keys)?;
    let mut plain = vec![0; at.region.plain() as usize];
    for b in at.region.blocks() {
        let range = b.offset as usize..b.offset as usize + b.len as usize;
        let short = pscale_search::Error::Corrupt("the object ends early");
        let mut raw = object.get(range).ok_or(short)?.to_vec();
        if !pscale_sst::crypt::crc_ok(&raw) {
            return Err(pscale_search::Error::Checksum);
        }
        let dst = &mut plain[b.at as usize..][..b.plain()];
        opener.open(&b, &mut raw, dst)?;
    }
    Ok(plain)
}

/// The files of the segment of `db` at `at`, from its pack's `object`.
pub fn read(object: &[u8], db: u64, at: &Placed, keys: &dyn Keyring) -> Result<Files> {
    let plain = plain(object, db, at, keys)?;
    let files = at.region.contents(&plain[..at.region.len as usize])?.files;
    let own = files.into_iter().map(|(n, r)| (n, plain[r].to_vec()));
    Ok(own.collect())
}
