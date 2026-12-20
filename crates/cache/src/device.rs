//! The NVMe tier's storage: a fixed-size byte device. [`FileDevice`] is a file or a raw
//! namespace; [`MemDevice`] is the simulator's, with bit flips and failing writes on demand.
//!
//! [`FileDevice::open_direct`] bypasses the kernel's page cache (`O_DIRECT`), so a cached
//! block is held once, in the cache's own budget, and nothing of it lingers where a revocation
//! cannot reach. Direct I/O needs offsets, lengths and buffers aligned to [`ALIGN`]; the device
//! keeps the byte-granular contract by going through aligned bounce buffers.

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

/// The alignment direct I/O needs: the logical block size of every NVMe namespace pscale
/// formats, and the page size.
pub const ALIGN: usize = 4096;

/// A file (or block device node) of a fixed size.
#[derive(Debug)]
pub struct FileDevice {
    file: File,
    size: u64,
    direct: bool,
    /// Serialises read-modify-write of the aligned blocks an unaligned direct write touches.
    rmw: Mutex<()>,
}

/// `len` bytes aligned to [`ALIGN`], zeroed, inside a heap buffer a little larger.
struct AlignedBuf {
    buf: Vec<u8>,
    at: usize,
    len: usize,
}

impl AlignedBuf {
    fn new(len: usize) -> io::Result<Self> {
        let buf = vec![0u8; len + ALIGN];
        let at = buf.as_ptr().align_offset(ALIGN);
        if at >= ALIGN {
            return Err(io::Error::other("no aligned offset in the bounce buffer"));
        }
        Ok(Self { buf, at, len })
    }

    fn get(&self) -> &[u8] {
        &self.buf[self.at..self.at + self.len]
    }

    fn get_mut(&mut self) -> &mut [u8] {
        &mut self.buf[self.at..self.at + self.len]
    }
}

/// The aligned span covering `len` bytes at `offset`: (start, length).
fn aligned_span(offset: u64, len: usize) -> io::Result<(u64, usize)> {
    let a = ALIGN as u64;
    let end = offset
        .checked_add(len as u64)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "range overflows"))?;
    let start = offset / a * a;
    let end = end.div_ceil(a) * a;
    let span = usize::try_from(end - start)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "range too long"))?;
    Ok((start, span))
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
        Ok(Self {
            file,
            size,
            direct: false,
            rmw: Mutex::new(()),
        })
    }

    /// Open `path` for direct I/O, bypassing the page cache, sized as [`FileDevice::open`]
    /// does but rounded up to [`ALIGN`]. Linux only; a file system that refuses `O_DIRECT`
    /// (tmpfs) fails here rather than silently caching.
    #[cfg(target_os = "linux")]
    pub fn open_direct(path: &Path, size: u64) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let size = size.div_ceil(ALIGN as u64) * ALIGN as u64;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_DIRECT)
            .open(path)?;
        if file.metadata()?.len() < size {
            file.set_len(size)?;
        }
        Ok(Self {
            file,
            size,
            direct: true,
            rmw: Mutex::new(()),
        })
    }

    /// Whether reads and writes bypass the page cache.
    pub fn is_direct(&self) -> bool {
        self.direct
    }
}

impl BlockDevice for FileDevice {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        if !self.direct || buf.is_empty() {
            return self.file.read_exact_at(buf, offset);
        }
        let (start, span) = aligned_span(offset, buf.len())?;
        let mut bounce = AlignedBuf::new(span)?;
        self.file.read_exact_at(bounce.get_mut(), start)?;
        let from = (offset - start) as usize;
        buf.copy_from_slice(&bounce.get()[from..from + buf.len()]);
        Ok(())
    }

    fn write_at(&self, data: &[u8], offset: u64) -> io::Result<()> {
        if !self.direct || data.is_empty() {
            return self.file.write_all_at(data, offset);
        }
        let (start, span) = aligned_span(offset, data.len())?;
        let mut bounce = AlignedBuf::new(span)?;
        let from = (offset - start) as usize;
        let _rmw = self
            .rmw
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Keep the bytes around `data` in its first and last aligned blocks.
        if from != 0 {
            self.file
                .read_exact_at(&mut bounce.get_mut()[..ALIGN], start)?;
        }
        let tail = span - ALIGN;
        if !(from + data.len()).is_multiple_of(ALIGN) && (tail != 0 || from == 0) {
            self.file
                .read_exact_at(&mut bounce.get_mut()[tail..], start + tail as u64)?;
        }
        bounce.get_mut()[from..from + data.len()].copy_from_slice(data);
        self.file.write_all_at(bounce.get(), start)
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_direct_device_reads_and_writes_any_range_as_a_buffered_one_does() {
        let dir = tempfile::tempdir().unwrap();
        let size = 64 << 10;
        let direct = FileDevice::open_direct(&dir.path().join("d.dev"), size - 100).unwrap();
        let plain = FileDevice::open(&dir.path().join("p.dev"), size).unwrap();
        assert!(direct.is_direct() && !plain.is_direct());
        let flags = |f: &File| {
            use std::os::fd::AsRawFd;
            let info =
                std::fs::read_to_string(format!("/proc/self/fdinfo/{}", f.as_raw_fd())).unwrap();
            let flags = info
                .lines()
                .find_map(|l| l.strip_prefix("flags:"))
                .unwrap()
                .trim();
            i32::from_str_radix(flags, 8).unwrap()
        };
        assert_ne!(
            flags(&direct.file) & libc::O_DIRECT,
            0,
            "the kernel holds O_DIRECT"
        );
        assert_eq!(flags(&plain.file) & libc::O_DIRECT, 0);
        assert_eq!(direct.size(), size, "rounded up to whole blocks");
        let writes: [(u64, usize); 7] = [
            (0, 4096),
            (10, 5),
            (4090, 20),
            (8192, 3 * 4096),
            (20_000, 9_000),
            (4096 * 9 + 1, 4095),
            (size - 7, 7),
        ];
        for (n, (at, len)) in writes.iter().enumerate() {
            let data: Vec<u8> = (0..*len).map(|i| (i * 31 + n * 7) as u8).collect();
            direct.write_at(&data, *at).unwrap();
            plain.write_at(&data, *at).unwrap();
        }
        direct.sync().unwrap();
        let (mut a, mut b) = (vec![0u8; size as usize], vec![0u8; size as usize]);
        direct.read_at(&mut a, 0).unwrap();
        plain.read_at(&mut b, 0).unwrap();
        assert!(a == b, "the direct device holds what the buffered one does");
        for (at, len) in [(3u64, 1usize), (4095, 2), (12_345, 6_789), (size - 1, 1)] {
            let (mut x, mut y) = (vec![0u8; len], vec![0u8; len]);
            direct.read_at(&mut x, at).unwrap();
            plain.read_at(&mut y, at).unwrap();
            assert_eq!(x, y);
        }
        assert!(direct.read_at(&mut [0u8; 2], size - 1).is_err());
        assert!(direct.write_at(b"x", u64::MAX).is_err());
    }

    #[test]
    fn aligned_spans_cover_the_range_in_whole_blocks() {
        assert_eq!(aligned_span(0, 4096).unwrap(), (0, 4096));
        assert_eq!(aligned_span(1, 1).unwrap(), (0, 4096));
        assert_eq!(aligned_span(4095, 2).unwrap(), (0, 8192));
        assert_eq!(aligned_span(8192, 0).unwrap(), (8192, 0));
        let b = AlignedBuf::new(4096).unwrap();
        assert_eq!(b.get().as_ptr() as usize % ALIGN, 0);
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
