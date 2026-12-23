//! The node's keys on one machine: a master key in a file, and a key per database derived from
//! it. The key hierarchy in a key management service (OQ-31) takes the file's place.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_crypto::module::{ModuleAead, ModuleRandom};
use pscale_crypto::{Aead as _, Key, MacKey, Nonce, SecureRandom, sst_key};
use pscale_sst::crypt::{Cipher, Keyring, MAC_LEN, NONCE_LEN, TAG_LEN};
use pscale_sst::error::Error;
use pscale_store::BoxedAead;
use pscale_txlog::{Ciphers, GroupId};

use crate::Membership;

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

/// Writes a file that is whole or not there.
pub(crate) fn replace(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let new = path.with_extension("new");
    let _ = fs::remove_file(&new);
    let mut o = OpenOptions::new();
    let mut f = o.write(true).create_new(true).mode(mode).open(&new)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&new, path)?;
    sync(path.parent())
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

    /// Locks `dir`, which is the data of `c`'s node from now on, and reads the cluster's key.
    pub(crate) fn of_cluster(dir: &Path, log: &Path, c: &Membership) -> io::Result<Self> {
        let directory = lock(dir)?;
        // Before anything is written: what is written cannot be changed.
        let key = Self::read(&c.key, false)?;
        let own = dir.join("master.key");
        if own.try_exists()? {
            let e = format!(
                "{} is there: the data is a server's of one node",
                own.display()
            );
            return Err(bad(e));
        }
        let name = dir.join("node");
        let was = match fs::read_to_string(&name) {
            Ok(was) => was,
            // Not beside a log: that is another's, or was made for other voters.
            Err(e) if e.kind() == io::ErrorKind::NotFound && !log.try_exists()? => String::new(),
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", name.display()))),
        };
        let is = c.file.held_by(c.node);
        let gone = |line: &&str| !is.lines().any(|l| l == *line);
        if let Some(line) = was.lines().find(gone) {
            let e = format!(
                "{} was made for \"{line}\", which cannot change",
                dir.display()
            );
            return Err(bad(e));
        }
        if was != is {
            replace(&name, is.as_bytes(), 0o644)?;
        }
        Ok(MasterKey {
            key,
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
        // A torn key would lose what is written under it.
        replace(path, &bytes, 0o600)?;
        Ok(Key::from_bytes(bytes))
    }

    /// A secret for `label` that stays the same as long as the key does.
    pub(crate) fn secret(&self, label: &[u8], part: &[u8]) -> [u8; 32] {
        *self.key.derive(label, &[part]).expose_secret()
    }
}

impl MasterKey {
    /// The keys of the files written from this node's log.
    pub(crate) fn files(&self) -> FileKeys {
        FileKeys {
            key: self.key.clone(),
            directory: self.key.derive(b"sst directories", &[]),
        }
    }

    /// The key that manifests are authenticated under.
    pub(crate) fn manifests(&self) -> MacKey {
        MacKey::new(&self.key.derive(b"manifests", &[]))
    }

    /// The key that groups' config records are authenticated under.
    pub(crate) fn config_records(&self) -> MacKey {
        MacKey::new(&self.key.derive(b"config records", &[]))
    }

    /// A number for the cluster, by which its objects differ from those of others.
    pub(crate) fn cluster(&self) -> u64 {
        first(self.secret(b"cluster number", b""))
    }

    /// The number of the bucket that `group`'s files are in, drawn once by drawing the key: two
    /// servers may share an object store. A server of one node has the first group's.
    pub(crate) fn bucket(&self, group: GroupId) -> u64 {
        first(match group {
            1 => self.secret(b"bucket", b""),
            g => self.secret(b"bucket", &g.to_be_bytes()),
        })
    }
}

fn first(secret: [u8; 32]) -> u64 {
    u64::from_be_bytes(std::array::from_fn(|i| secret[i]))
}

fn database(master: &Key, db: u64) -> Key {
    master.derive(b"db", &[&db.to_be_bytes()])
}

/// The module's generator, for one session.
pub(crate) fn secure_random() -> Box<dyn SecureRandom + Send> {
    Box::new(ModuleRandom::new())
}

/// 128 random bits, for the name of a file or the seed of a hash.
///
/// # Panics
///
/// If the crypto module's generator fails: no file may be written then, and no node starts.
pub(crate) fn random() -> u128 {
    let mut b = [0; 16];
    let filled = ModuleRandom::new().fill(&mut b);
    filled.expect("the crypto module's random generator");
    u128::from_be_bytes(b)
}

/// The keys of SSTs (docs/design/security.md): one per database, at its first version, since
/// rotation needs the key management service.
pub(crate) struct FileKeys {
    key: Key,
    directory: Key,
}

const VERSION: u32 = 1;

impl FileKeys {
    fn dek(&self, db: u64, version: u32) -> Result<Key, Error> {
        if version != VERSION {
            return Err(Error::Revoked(db));
        }
        Ok(database(&self.key, db))
    }
}

impl Keyring for FileKeys {
    fn current_version(&self, _: u64) -> Result<u32, Error> {
        Ok(VERSION)
    }

    fn sst_cipher(&self, db: u64, version: u32, sst: u128) -> Result<Arc<dyn Cipher>, Error> {
        Ok(FileCipher::under(&sst_key(&self.dek(db, version)?, sst)))
    }

    fn range_cipher(&self, db: u64, version: u32) -> Result<Arc<dyn Cipher>, Error> {
        Ok(FileCipher::under(
            &self.dek(db, version)?.derive(b"range", &[]),
        ))
    }

    fn directory_mac(&self, sst: u128, payload: &[u8]) -> Result<[u8; MAC_LEN], Error> {
        let key = self.directory.derive(b"sst-dir", &[&sst.to_be_bytes()]);
        let mac = MacKey::new(&key).sign(payload);
        Ok(std::array::from_fn(|i| mac[i]))
    }
}

struct FileCipher(ModuleAead);

impl FileCipher {
    fn under(key: &Key) -> Arc<dyn Cipher> {
        Arc::new(FileCipher(ModuleAead::new(key)))
    }
}

impl Cipher for FileCipher {
    fn seal(&self, aad: &[u8], buf: &mut [u8]) -> Result<([u8; NONCE_LEN], [u8; TAG_LEN]), Error> {
        let (nonce, tag) = self.0.seal_shared(aad, buf).map_err(|_| Error::Crypto)?;
        Ok((*nonce.as_bytes(), tag))
    }

    fn open(&self, nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &mut [u8]) -> Result<usize, Error> {
        let plain = self.0.open(Nonce::from_bytes(*nonce), aad, sealed);
        plain.map(|p| p.len()).map_err(|_| Error::Crypto)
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
        let key = database(&self.key, db);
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
    fn a_directory_that_cannot_be_made_durable_is_named() {
        let missing = std::env::temp_dir().join("pscale-no-such-directory");
        let e = sync(Some(&missing)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(e.to_string().contains("pscale-no-such-directory"), "{e}");
        let e = sync_above(&missing.join("data")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        // A relative path with no directory in it is in the current one.
        sync(Some(Path::new(""))).unwrap();
        sync(None).unwrap();
    }

    /// Root may read every directory, so only another user sees the difference.
    #[test]
    fn a_directory_above_that_may_not_be_read_was_there_before() {
        let above = std::env::temp_dir().join(format!("pscale-unread-{}", std::process::id()));
        let data = above.join("data");
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&above, fs::Permissions::from_mode(0o300)).unwrap();
        let synced = sync_above(&data);
        fs::set_permissions(&above, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&above).unwrap();
        synced.unwrap();
    }

    /// Another number would not find the files that a server has written.
    #[test]
    fn the_first_group_s_bucket_is_the_one_it_always_was() {
        let dir = std::env::temp_dir().join(format!("pscale-bucket-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        replace(&dir.join("master.key"), &[7; 32], 0o600).unwrap();
        let k = MasterKey::load(&dir, &dir.join("log")).unwrap();
        assert_eq!(k.bucket(1), 4_323_690_442_505_589_046);
        fs::remove_dir_all(&dir).unwrap();
    }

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

    #[test]
    fn a_file_s_sections_open_under_its_own_key_alone() {
        let keys = |b| FileKeys {
            key: Key::from_bytes([b; 32]),
            directory: Key::from_bytes([b + 1; 32]),
        };
        let a = keys(1);
        assert_eq!(a.current_version(7).unwrap(), VERSION);
        let sealer = a.sst_cipher(7, VERSION, 9).unwrap();
        let mut sealed = b"some rows".to_vec();
        let (nonce, tag) = sealer.seal(b"place", &mut sealed).unwrap();
        sealed.extend(tag);
        let open = |c: Arc<dyn Cipher>, aad: &[u8]| {
            let mut b = sealed.clone();
            c.open(&nonce, aad, &mut b).map(|n| b[..n].to_vec())
        };
        let again = a.sst_cipher(7, VERSION, 9).unwrap();
        assert_eq!(open(again, b"place").unwrap(), b"some rows");
        for (cipher, aad) in [
            (a.sst_cipher(7, VERSION, 9), &b"another place"[..]),
            (a.sst_cipher(7, VERSION, 8), b"place"),
            (a.sst_cipher(6, VERSION, 9), b"place"),
            (a.range_cipher(7, VERSION), b"place"),
            (keys(2).sst_cipher(7, VERSION, 9), b"place"),
        ] {
            assert!(matches!(open(cipher.unwrap(), aad), Err(Error::Crypto)));
        }
        assert!(a.sst_cipher(7, 2, 9).is_err() && a.range_cipher(7, 0).is_err());
    }

    #[test]
    fn a_directory_s_mac_is_the_file_s() {
        let keys = FileKeys {
            key: Key::from_bytes([1; 32]),
            directory: Key::from_bytes([2; 32]),
        };
        let mac = keys.directory_mac(1, b"directory").unwrap();
        assert_eq!(mac, keys.directory_mac(1, b"directory").unwrap());
        assert_ne!(mac, keys.directory_mac(2, b"directory").unwrap());
        assert_ne!(mac, keys.directory_mac(1, b"directors").unwrap());
        assert_ne!(random(), random());
    }
}
