//! A directory of append-only numbered files, as a log store sees a disk, and the simulator's
//! version of it: writes are lost until synced, a crash keeps a random prefix of the unsynced
//! writes and tears the last one kept, and a synced bit can be flipped on demand.

use std::collections::BTreeMap;
use std::io;

use crate::{Entropy, FlushBuf};

/// The files a log store keeps: numbered, written at offsets, synced, read whole at startup.
pub trait LogDisk {
    /// The files present, in increasing order.
    fn list(&mut self) -> io::Result<Vec<u64>>;
    /// Creates an empty file; the creation is durable when this returns.
    fn create(&mut self, file: u64) -> io::Result<()>;
    /// Writes `data` at `offset`. Under direct I/O both are multiples of 4 KiB.
    fn write_at(&mut self, file: u64, offset: u64, data: &[u8]) -> io::Result<()>;
    /// [`LogDisk::write_at`] of the contents of `data`, which is empty afterwards: a disk that goes on
    /// with them may keep the buffer, and leave another.
    fn write_buf(&mut self, file: u64, offset: u64, data: &mut FlushBuf) -> io::Result<()> {
        data.write(|at, part| self.write_at(file, offset + at, part))?;
        data.clear();
        Ok(())
    }
    /// Makes every completed write to `file` durable (`fdatasync`).
    fn sync(&mut self, file: u64) -> io::Result<()>;
    /// Replaces `out` with the file's contents.
    fn read_all(&mut self, file: u64, out: &mut Vec<u8>) -> io::Result<()>;
    /// Deletes a file; durable when this returns.
    fn remove(&mut self, file: u64) -> io::Result<()>;
}

#[derive(Clone, Debug, Default)]
struct SimFile {
    /// What a crash keeps for certain.
    durable: Vec<u8>,
    /// What a read sees now.
    current: Vec<u8>,
    /// Writes since the last sync, in order.
    pending: Vec<(u64, Vec<u8>)>,
}

/// Counts of what a [`SimDisk`] was asked to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskStats {
    /// `write_at` calls.
    pub writes: u64,
    /// Bytes written.
    pub bytes: u64,
    /// `sync` calls.
    pub syncs: u64,
}

/// The simulator's disk. Every write must fall at or past the file's synced length when
/// `no_rewrite` is set, as direct I/O over 4 KiB blocks requires of a log (OQ-50).
#[derive(Clone, Debug, Default)]
pub struct SimDisk {
    files: BTreeMap<u64, SimFile>,
    stats: DiskStats,
    /// Refuse a write that touches synced bytes.
    pub no_rewrite: bool,
    /// Fail the next write or sync with an I/O error.
    pub fail_next: bool,
    /// Let the next write land, then fail the sync after it.
    pub fail_after_write: bool,
}

impl SimDisk {
    /// An empty disk that refuses rewrites of synced bytes.
    pub fn new() -> Self {
        Self {
            no_rewrite: true,
            ..Self::default()
        }
    }

    /// What it was asked to do so far.
    pub fn stats(&self) -> DiskStats {
        self.stats
    }

    /// A crash after which any of the 4 KiB blocks written since the last sync are there and any others are
    /// not, whichever write they are of: the kernel and the disk take them in any order.
    pub fn crash_anywhere(&mut self, rng: &mut Entropy) {
        for f in self.files.values_mut() {
            let mut img = f.durable.clone();
            // Often nearly all or nearly none.
            let landed = [0.02, 0.5, 0.98, 1.0][rng.below(4) as usize];
            for (off, data) in &f.pending {
                for (b, block) in data.chunks(4096).enumerate() {
                    if rng.chance(landed) {
                        put(&mut img, *off + (b * 4096) as u64, block);
                    }
                }
            }
            f.pending.clear();
            f.current = img.clone();
            f.durable = img;
        }
    }

    /// A crash: each file keeps its synced bytes plus a random prefix of its unsynced writes.
    /// The last one kept is torn: either cut at a random length, or, as direct I/O may leave
    /// it, only a random subset of its 4 KiB blocks reaches the disk (the rest read as zeros).
    pub fn crash(&mut self, rng: &mut Entropy) {
        for f in self.files.values_mut() {
            let mut img = f.durable.clone();
            let keep = rng.below(f.pending.len() as u64 + 1) as usize;
            for (i, (off, data)) in f.pending.iter().take(keep).enumerate() {
                if i + 1 < keep {
                    put(&mut img, *off, data);
                } else if rng.chance(0.5) {
                    let len = rng.below(data.len() as u64 + 1) as usize;
                    put(&mut img, *off, &data[..len]);
                } else {
                    for (b, block) in data.chunks(4096).enumerate() {
                        let at = *off + (b * 4096) as u64;
                        if rng.chance(0.5) {
                            put(&mut img, at, block);
                        } else if img.len() < (at as usize + block.len()) {
                            put(&mut img, at, &vec![0; block.len()]);
                        }
                    }
                }
            }
            f.pending.clear();
            f.current = img.clone();
            f.durable = img;
        }
    }

    /// Flips one bit of a file, synced or not.
    pub fn flip(&mut self, file: u64, offset: u64, bit: u8) {
        let f = self.files.get_mut(&file).expect("file exists");
        for img in [&mut f.durable, &mut f.current] {
            if let Some(b) = img.get_mut(offset as usize) {
                *b ^= 1 << (bit % 8);
            }
        }
    }

    /// The bytes a file holds now, for checks.
    pub fn contents(&self, file: u64) -> Option<&[u8]> {
        self.files.get(&file).map(|f| f.current.as_slice())
    }

    fn fail(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.fail_next) {
            return Err(io::Error::other("injected disk failure"));
        }
        Ok(())
    }

    fn file(&mut self, file: u64) -> io::Result<&mut SimFile> {
        self.files
            .get_mut(&file)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file"))
    }
}

fn put(img: &mut Vec<u8>, offset: u64, data: &[u8]) {
    let end = offset as usize + data.len();
    if img.len() < end {
        img.resize(end, 0);
    }
    img[offset as usize..end].copy_from_slice(data);
}

impl LogDisk for SimDisk {
    fn list(&mut self) -> io::Result<Vec<u64>> {
        Ok(self.files.keys().copied().collect())
    }

    fn create(&mut self, file: u64) -> io::Result<()> {
        self.fail()?;
        self.files.entry(file).or_default();
        Ok(())
    }

    fn write_at(&mut self, file: u64, offset: u64, data: &[u8]) -> io::Result<()> {
        self.fail()?;
        let no_rewrite = self.no_rewrite;
        let f = self.file(file)?;
        if no_rewrite && offset < f.durable.len() as u64 {
            return Err(io::Error::other(format!(
                "rewrite of synced bytes at {offset} (synced {})",
                f.durable.len()
            )));
        }
        put(&mut f.current, offset, data);
        f.pending.push((offset, data.to_vec()));
        self.stats.writes += 1;
        if std::mem::take(&mut self.fail_after_write) {
            self.fail_next = true;
        }
        self.stats.bytes += data.len() as u64;
        Ok(())
    }

    fn sync(&mut self, file: u64) -> io::Result<()> {
        self.fail()?;
        let f = self.file(file)?;
        // Apply what changed rather than copy the whole file: a sync costs its writes.
        for (off, data) in f.pending.drain(..) {
            put(&mut f.durable, off, &data);
        }
        self.stats.syncs += 1;
        Ok(())
    }

    fn read_all(&mut self, file: u64, out: &mut Vec<u8>) -> io::Result<()> {
        let f = self.file(file)?;
        out.clear();
        out.extend_from_slice(&f.current);
        Ok(())
    }

    fn remove(&mut self, file: u64) -> io::Result<()> {
        self.fail()?;
        self.files.remove(&file);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_keeps_synced_bytes_and_a_torn_prefix_of_the_rest() {
        let mut seen_torn = false;
        let mut seen_lost = false;
        for seed in 0..64 {
            let mut d = SimDisk::new();
            d.create(1).unwrap();
            d.write_at(1, 0, &[1; 8]).unwrap();
            d.sync(1).unwrap();
            d.write_at(1, 8, &[2; 8]).unwrap();
            d.write_at(1, 16, &[3; 8]).unwrap();
            d.crash(&mut Entropy::new(seed));
            let c = d.contents(1).unwrap().to_vec();
            assert_eq!(&c[..8], &[1; 8], "synced bytes survive");
            assert!(c.len() <= 24);
            // Each unsynced byte is what was written or, for a block that never landed, zero.
            assert!(
                c[8..]
                    .iter()
                    .enumerate()
                    .all(|(i, &b)| b == 0 || b == if i < 8 { 2 } else { 3 })
            );
            seen_lost |= c.len() == 8;
            seen_torn |= !c.len().is_multiple_of(8);
            // After a crash what is left is durable.
            let mut out = Vec::new();
            d.read_all(1, &mut out).unwrap();
            assert_eq!(out, c);
        }
        assert!(seen_torn && seen_lost);
    }

    #[test]
    fn a_torn_write_is_a_prefix_or_whole_blocks_each_landed_or_zero() {
        const N: usize = 3 * 4096;
        let data: Vec<u8> = (0..N).map(|i| (i / 4096 + 1) as u8).collect();
        let (mut prefix, mut gap, mut whole) = (false, false, false);
        for seed in 0..200 {
            let mut d = SimDisk::new();
            d.create(1).unwrap();
            d.write_at(1, 0, &[9; 8]).unwrap();
            d.write_at(1, 8, &data).unwrap();
            d.crash(&mut Entropy::new(seed));
            let c = d.contents(1).unwrap();
            if c.len() <= 8 {
                // Only the first write: a prefix of it, or its block lost to zeros.
                assert!(c.iter().all(|&b| b == 9) || c.iter().all(|&b| b == 0));
                continue;
            }
            // The first write, kept before the last, is whole.
            assert_eq!(&c[..8], &[9; 8]);
            let rest = &c[8..];
            if rest.len() < N {
                assert_eq!(rest, &data[..rest.len()], "a torn length keeps a prefix");
                prefix |= !rest.len().is_multiple_of(4096);
                continue;
            }
            assert_eq!(rest.len(), N);
            let blocks: Vec<bool> = rest
                .chunks(4096)
                .zip(data.chunks(4096))
                .map(|(got, want)| {
                    assert!(got == want || got.iter().all(|&b| b == 0), "seed {seed}");
                    got == want
                })
                .collect();
            gap |= blocks.windows(2).any(|w| !w[0] && w[1]);
            whole |= blocks.iter().all(|&b| b);
        }
        assert!(prefix && gap && whole, "{prefix} {gap} {whole}");
    }

    #[test]
    fn a_flipped_bit_flips_back() {
        let mut d = SimDisk::new();
        d.create(1).unwrap();
        d.write_at(1, 0, &[0b1010_1010]).unwrap();
        d.flip(1, 0, 0);
        assert_eq!(d.contents(1).unwrap()[0], 0b1010_1011);
        d.flip(1, 0, 0);
        assert_eq!(d.contents(1).unwrap()[0], 0b1010_1010);
    }

    #[test]
    fn rewrites_failures_flips_and_stats() {
        let mut d = SimDisk::new();
        d.create(7).unwrap();
        d.write_at(7, 0, &[0; 16]).unwrap();
        d.sync(7).unwrap();
        assert!(
            d.write_at(7, 8, &[1]).is_err(),
            "synced bytes are never rewritten"
        );
        d.no_rewrite = false;
        d.write_at(7, 8, &[1]).unwrap();
        d.flip(7, 0, 3);
        assert_eq!(d.contents(7).unwrap()[0], 8);
        d.fail_next = true;
        assert!(d.sync(7).is_err());
        d.fail_after_write = true;
        d.write_at(7, 16, &[2]).unwrap();
        assert!(d.sync(7).is_err());
        assert!(d.write_at(9, 0, &[1]).is_err(), "no such file");
        assert_eq!(d.list().unwrap(), vec![7]);
        d.remove(7).unwrap();
        assert!(d.list().unwrap().is_empty());
        assert_eq!(
            d.stats(),
            DiskStats {
                writes: 3,
                bytes: 18,
                syncs: 1
            }
        );
    }
}
