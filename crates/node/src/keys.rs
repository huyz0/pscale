//! The node's keys on one machine: a master key in a file, and a key per database derived from
//! it. The key hierarchy in a key management service (OQ-31) takes the file's place.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use pscale_crypto::module::{ModuleAead, ModuleRandom};
use pscale_crypto::{Key, SecureRandom};
use pscale_store::BoxedAead;
use pscale_txlog::Ciphers;

/// The master key.
pub(crate) struct MasterKey(Key);

fn bad(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl MasterKey {
    /// The key in `path`, made and written there, readable by its owner alone, if `fresh`. A key
    /// missing beside data that needs it is an error: a new one would not open the data.
    pub(crate) fn load(path: &Path, fresh: bool) -> io::Result<Self> {
        match OpenOptions::new().read(true).open(path) {
            Ok(mut f) => {
                if f.metadata()?.permissions().mode() & 0o077 != 0 {
                    return Err(bad(format!(
                        "{} may be read by others: its mode must be 0600",
                        path.display()
                    )));
                }
                let mut bytes = Vec::with_capacity(32);
                f.read_to_end(&mut bytes)?;
                let bytes = <[u8; 32]>::try_from(bytes);
                let bytes = bytes.map_err(|_| bad(format!("{} is no key", path.display())))?;
                Ok(MasterKey(Key::from_bytes(bytes)))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && fresh => Self::create(path),
            Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
    }

    fn create(path: &Path) -> io::Result<Self> {
        let mut bytes = [0; 32];
        let filled = ModuleRandom::new().fill(&mut bytes);
        filled.map_err(|_| io::Error::other("no randomness for the master key"))?;
        // Whole or not there: a torn key would lose what is written under it.
        let new = path.with_extension("new");
        let _ = fs::remove_file(&new);
        let mut o = OpenOptions::new();
        let mut f = o.write(true).create_new(true).mode(0o600).open(&new)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::rename(&new, path)?;
        fs::File::open(path.parent().unwrap_or(Path::new(".")))?.sync_all()?;
        Ok(MasterKey(Key::from_bytes(bytes)))
    }

    /// A secret for `label` that stays the same as long as the key does.
    pub(crate) fn secret(&self, label: &[u8], part: &[u8]) -> [u8; 32] {
        *self.0.derive(label, &[part]).expose_secret()
    }
}

impl Ciphers for MasterKey {
    type Aead = BoxedAead;

    fn dek(&self, db: u64) -> Option<Key> {
        Some(self.0.derive(b"db", &[&db.to_be_bytes()]))
    }

    fn revoked(&self, _: u64) -> bool {
        false
    }

    fn aead(&mut self, key: &Key) -> BoxedAead {
        BoxedAead::new(ModuleAead::new(key))
    }
}
