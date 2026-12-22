//! The real disk: a directory of numbered files written with `O_DIRECT` on Linux, so a flush
//! goes to the device without a second copy in the page cache, and synced with `fdatasync`.
//!
//! A sync after a write past a file's end also writes the file system's metadata (the size, new
//! extents, a journal commit where there is one), which costs as much again as the write. So a small write past the end writes zeros after itself, up
//! to the next [`FILL`], and the next small writes overwrite those: Postgres fills its log files
//! with zeros for the same reason. Replay reads zeros as the end of the file.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use pscale_sim::LogDisk;

use crate::aligned::AlignedBuf;
use crate::format::BLOCK;

/// Zeros reach to a multiple of this.
const FILL: u64 = 512 << 10;

/// A write larger than this writes no zeros: next to its own cost the metadata's is small, and
/// the zeros would double what a bulk load writes.
const SMALL: usize = 64 << 10;

/// An open file and where its written blocks end, zeros included.
#[derive(Debug)]
struct LogFile {
    file: File,
    end: u64,
}

/// A directory of log files (see the module docs).
#[derive(Debug)]
pub struct DirDisk {
    dir: PathBuf,
    open: BTreeMap<u64, LogFile>,
    direct: bool,
    zeros: AlignedBuf,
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
            zeros: AlignedBuf::default(),
        })
    }

    fn path(&self, file: u64) -> PathBuf {
        self.dir.join(format!("{file:016x}.log"))
    }

    fn sync_dir(&self) -> io::Result<()> {
        File::open(&self.dir)?.sync_all()
    }

    fn handle(&mut self, file: u64) -> io::Result<&mut LogFile> {
        if !self.open.contains_key(&file) {
            let mut o = OpenOptions::new();
            o.read(true).write(true);
            #[cfg(target_os = "linux")]
            if self.direct {
                use std::os::unix::fs::OpenOptionsExt;
                o.custom_flags(libc::O_DIRECT);
            }
            let f = o.open(self.path(file))?;
            let end = f.metadata()?.len();
            self.open.insert(file, LogFile { file: f, end });
        }
        Ok(self.open.get_mut(&file).expect("opened above"))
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
        let f = self.handle(file)?;
        f.file.write_all_at(data, offset)?;
        let end = offset + data.len() as u64;
        if end <= f.end {
            return Ok(());
        }
        f.end = end;
        if data.len() <= SMALL {
            let fill = (end + 1).next_multiple_of(FILL);
            self.zeros.clear();
            self.zeros.vec().resize(FILL as usize + BLOCK, 0);
            let f = self.open.get_mut(&file).expect("written above");
            // The write itself is whole, so a disk too full for the zeros is not its failure.
            let zeros = &self.zeros.data()[..(fill - end) as usize];
            if f.file.write_all_at(zeros, end).is_ok() {
                f.end = fill;
            }
        }
        Ok(())
    }

    fn sync(&mut self, file: u64) -> io::Result<()> {
        self.handle(file)?.file.sync_data()
    }

    fn read_all(&mut self, file: u64, out: &mut Vec<u8>) -> io::Result<()> {
        out.clear();
        File::open(self.path(file))?.read_to_end(out)?;
        Ok(())
    }

    fn remove(&mut self, file: u64) -> io::Result<()> {
        self.open.remove(&file);
        fs::remove_file(self.path(file))?;
        self.sync_dir()
    }
}
