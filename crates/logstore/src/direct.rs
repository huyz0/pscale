//! The real disk: a directory of numbered files written with `O_DIRECT` on Linux, so a flush
//! goes to the device without a second copy in the page cache, and synced with `fdatasync`.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use pscale_sim::LogDisk;

/// A directory of log files (see the module docs).
#[derive(Debug)]
pub struct DirDisk {
    dir: PathBuf,
    open: BTreeMap<u64, File>,
    direct: bool,
}

impl DirDisk {
    /// The files in `dir`, written with direct I/O. Fails where the file system refuses it
    /// (tmpfs) rather than silently caching.
    #[cfg(target_os = "linux")]
    pub fn open_direct(dir: &Path) -> io::Result<Self> {
        Self::open(dir, true)
    }

    /// The files in `dir`, written through the page cache (for file systems without direct
    /// I/O, and for comparison).
    pub fn open_buffered(dir: &Path) -> io::Result<Self> {
        Self::open(dir, false)
    }

    fn open(dir: &Path, direct: bool) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            open: BTreeMap::new(),
            direct,
        })
    }

    fn path(&self, file: u64) -> PathBuf {
        self.dir.join(format!("{file:016x}.log"))
    }

    fn sync_dir(&self) -> io::Result<()> {
        File::open(&self.dir)?.sync_all()
    }

    fn handle(&mut self, file: u64) -> io::Result<&File> {
        if !self.open.contains_key(&file) {
            let mut o = OpenOptions::new();
            o.read(true).write(true);
            #[cfg(target_os = "linux")]
            if self.direct {
                use std::os::unix::fs::OpenOptionsExt;
                o.custom_flags(libc::O_DIRECT);
            }
            let f = o.open(self.path(file))?;
            self.open.insert(file, f);
        }
        Ok(&self.open[&file])
    }

    /// Whether writes bypass the page cache.
    pub fn is_direct(&self) -> bool {
        self.direct
    }
}

impl LogDisk for DirDisk {
    fn list(&mut self) -> io::Result<Vec<u64>> {
        let mut ids = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            let name = e?.file_name();
            let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".log")) else {
                continue;
            };
            if let Ok(id) = u64::from_str_radix(stem, 16) {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    fn create(&mut self, file: u64) -> io::Result<()> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path(file))?;
        self.sync_dir()?;
        self.handle(file).map(|_| ())
    }

    fn write_at(&mut self, file: u64, offset: u64, data: &[u8]) -> io::Result<()> {
        self.handle(file)?.write_all_at(data, offset)
    }

    fn sync(&mut self, file: u64) -> io::Result<()> {
        self.handle(file)?.sync_data()
    }

    fn read_all(&mut self, file: u64, out: &mut Vec<u8>) -> io::Result<()> {
        out.clear();
        let bytes = fs::read(self.path(file))?;
        out.extend_from_slice(&bytes);
        Ok(())
    }

    fn remove(&mut self, file: u64) -> io::Result<()> {
        self.open.remove(&file);
        fs::remove_file(self.path(file))?;
        self.sync_dir()
    }
}
