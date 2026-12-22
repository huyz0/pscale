//! The node's keys on one machine: a master key in a file, and a key per database derived from
//! it. The key hierarchy in a key management service (OQ-31) takes the file's place.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use pscale_crypto::module::{ModuleAead, ModuleRandom};
use pscale_crypto::{Key, SecureRandom};
use pscale_store::BoxedAead;
use pscale_txlog::Ciphers;

/// The master key, and the lock on its directory, which so lives as long as the store that uses
/// the key: a second process that wrote the log would undo what this one acknowledged.
pub(crate) struct MasterKey {
    key: Key,
    /// Databases' keys as last derived: every commit window asks for one twice.
    derived: Mutex<BTreeMap<u64, Key>>,
    _directory: File,
}

/// How many databases' keys are kept.
const DERIVED: usize = 1_024;

/// Makes a new entry of the directory `dir` durable.
pub(crate) fn sync(dir: Option<&Path>) -> io::Result<()> {
    let dir = dir.filter(|d| !d.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    let synced = File::open(dir).and_then(|f| f.sync_all());
    synced.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))
}

/// Makes `dir`'s own entry durable, and those of every directory above that was made with it. One
/// that this user may not read was there before.
pub(crate) fn sync_above(dir: &Path) -> io::Result<()> {
    for above in dir.ancestors().skip(1) {
        match sync(Some(above)) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
            r => r?,
        }
    }
    Ok(())
}

/// Locks `dir` against every other process.
fn lock(dir: &Path) -> io::Result<File> {
    let f = File::open(dir)?;
    f.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => {
            let e = format!("{} is in use by another process", dir.display());
            io::Error::new(io::ErrorKind::WouldBlock, e)
        }
        TryLockError::Error(e) => e,
    })?;
    Ok(f)
}

fn bad(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl MasterKey {
    /// Locks `dir` and reads the key in it, which is made, readable by its owner alone, if there
    /// is no `log` yet. A key missing beside a log is an error: a new one would not open it.
    pub(crate) fn load(dir: &Path, log: &Path) -> io::Result<Self> {
        let directory = lock(dir)?;
        Ok(MasterKey {
            key: Self::read(&dir.join("master.key"), !log.try_exists()?)?,
            derived: Mutex::default(),
            _directory: directory,
        })
    }

    fn read(path: &Path, fresh: bool) -> io::Result<Key> {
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
                Ok(Key::from_bytes(bytes))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && fresh => Self::create(path),
            Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
    }

    fn create(path: &Path) -> io::Result<Key> {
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
        sync(path.parent())?;
        Ok(Key::from_bytes(bytes))
    }

    /// A secret for `label` that stays the same as long as the key does.
    pub(crate) fn secret(&self, label: &[u8], part: &[u8]) -> [u8; 32] {
        *self.key.derive(label, &[part]).expose_secret()
    }
}

impl Ciphers for MasterKey {
    type Aead = BoxedAead;

    fn dek(&self, db: u64) -> Option<Key> {
        let mut all = self.derived.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = all.get(&db) {
            return Some(key.clone());
        }
        if all.len() >= DERIVED {
            all.clear();
        }
        let key = self.key.derive(b"db", &[&db.to_be_bytes()]);
        all.insert(db, key.clone());
        Some(key)
    }

    fn revoked(&self, _: u64) -> bool {
        false
    }

    fn aead(&mut self, key: &Key) -> BoxedAead {
        BoxedAead::new(ModuleAead::new(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_key_is_the_derived_one_and_the_kept_are_bounded() {
        let dir = std::env::temp_dir().join(format!("pscale-keys-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let k = MasterKey::load(&dir, &dir.join("log")).unwrap();
        for db in (0..DERIVED as u64 + 2).chain(0..3) {
            let want = k.key.derive(b"db", &[&db.to_be_bytes()]);
            assert_eq!(k.dek(db), Some(want.clone()));
            assert_eq!(k.dek(db), Some(want), "from the kept ones");
            assert!(k.derived.lock().unwrap().len() <= DERIVED);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
