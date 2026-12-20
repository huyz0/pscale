//! The NVMe tier's storage: a fixed-size byte device. [`FileDevice`] is a file or a raw
//! namespace; [`MemDevice`] is the simulator's, with bit flips and failing writes on demand.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

/// A fixed-size device read and written at offsets.
pub trait BlockDevice: Send + Sync + 'static {
    /// The device's size in bytes.
    fn size(&self) -> u64;
    /// Fill `buf` from `offset`.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
    /// Write all of `data` at `offset`.
    fn write_at(&self, data: &[u8], offset: u64) -> io::Result<()>;
    /// Make every completed write durable.
    fn sync(&self) -> io::Result<()>;
}

/// A file (or block device node) of a fixed size.
#[derive(Debug)]
pub struct FileDevice {
    file: File,
    size: u64,
}

impl FileDevice {
    /// Open `path`, creating it and extending it to `size` bytes if it is shorter.
    pub fn open(path: &Path, size: u64) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        if file.metadata()?.len() < size {
            file.set_len(size)?;
        }
        Ok(Self { file, size })
    }
}

impl BlockDevice for FileDevice {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.file.read_exact_at(buf, offset)
    }

    fn write_at(&self, data: &[u8], offset: u64) -> io::Result<()> {
        self.file.write_all_at(data, offset)
    }

    fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }
}

struct MemState {
    bytes: Vec<u8>,
    fail_writes: bool,
    writes: u64,
}

/// An in-memory device. Clones share the bytes, so a "restart" reopens the same device.
#[derive(Clone)]
pub struct MemDevice(Arc<Mutex<MemState>>);

impl MemDevice {
    /// `size` zero bytes.
    pub fn new(size: usize) -> Self {
        Self(Arc::new(Mutex::new(MemState {
            bytes: vec![0; size],
            fail_writes: false,
            writes: 0,
        })))
    }

    fn state(&self) -> MutexGuard<'_, MemState> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Flip one bit at `offset`, as a failing cell would.
    pub fn flip_bit(&self, offset: u64, bit: u8) {
        self.state().bytes[offset as usize] ^= 1 << (bit % 8);
    }

    /// Make every later write fail with ENOSPC (`StorageFull`), or succeed again.
    pub fn fail_writes(&self, fail: bool) {
        self.state().fail_writes = fail;
    }

    /// Writes that reached the device.
    pub fn writes(&self) -> u64 {
        self.state().writes
    }
}

fn range(len: usize, size: usize, offset: u64) -> io::Result<std::ops::Range<usize>> {
    let start =
        usize::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    match start.checked_add(len) {
        Some(end) if end <= size => Ok(start..end),
        _ => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
    }
}

impl BlockDevice for MemDevice {
    fn size(&self) -> u64 {
        self.state().bytes.len() as u64
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let state = self.state();
        let r = range(buf.len(), state.bytes.len(), offset)?;
        buf.copy_from_slice(&state.bytes[r]);
        Ok(())
    }

    fn write_at(&self, data: &[u8], offset: u64) -> io::Result<()> {
        let mut state = self.state();
        if state.fail_writes {
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        let r = range(data.len(), state.bytes.len(), offset)?;
        state.bytes[r].copy_from_slice(data);
        state.writes += 1;
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_device_reads_writes_and_fails_on_demand() {
        let d = MemDevice::new(64);
        d.write_at(b"abc", 10).unwrap();
        let mut buf = [0u8; 3];
        d.read_at(&mut buf, 10).unwrap();
        assert_eq!(&buf, b"abc");
        d.flip_bit(10, 0);
        d.read_at(&mut buf, 10).unwrap();
        assert_eq!(&buf, b"`bc");
        assert!(d.read_at(&mut buf, 62).is_err());
        assert!(d.write_at(b"x", u64::MAX).is_err());
        d.fail_writes(true);
        assert_eq!(
            d.write_at(b"x", 0).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        assert_eq!((d.writes(), d.size()), (1, 64));
        d.sync().unwrap();
    }

    #[test]
    fn file_device_round_trips_and_keeps_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.dev");
        let d = FileDevice::open(&path, 1 << 16).unwrap();
        d.write_at(b"region", 4096).unwrap();
        d.sync().unwrap();
        drop(d);
        let d = FileDevice::open(&path, 1 << 12).unwrap();
        assert_eq!(d.size(), 1 << 12);
        let mut buf = [0u8; 6];
        d.read_at(&mut buf, 4096).unwrap();
        assert_eq!(&buf, b"region");
    }
}
