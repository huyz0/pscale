//! A growable byte buffer whose contents start on a 4 KiB boundary, as `O_DIRECT` writes need,
//! without `unsafe`: the vector keeps a few spare bytes in front and moves its contents when a
//! reallocation shifts the alignment (rare: only when the buffer grows).

/// What direct I/O reads and writes at the least.
const BLOCK: usize = 4096;

/// A byte buffer whose contents start on a 4 KiB boundary (see the module docs).
#[derive(Debug, Default)]
pub struct AlignedBuf {
    raw: Vec<u8>,
    start: usize,
}

impl AlignedBuf {
    /// The vector to append to; its bytes before the current contents are not data.
    pub fn vec(&mut self) -> &mut Vec<u8> {
        &mut self.raw
    }

    /// Makes room for `n` more bytes such that what comes to be there need not move again: a large append
    /// begins with this.
    pub fn reserve(&mut self, n: usize) {
        // The last is for the zeros of a block that is not full.
        if self.raw.capacity() - self.raw.len() < n + BLOCK {
            self.raw.reserve(n + 2 * BLOCK);
            self.data();
        }
    }

    /// Whether nothing was appended since the last clear.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes appended since the last clear.
    pub fn len(&self) -> usize {
        self.raw.len() - self.start
    }

    /// Pads the contents with zeros to a whole number of blocks.
    pub fn pad(&mut self) {
        let n = self.len().div_ceil(BLOCK) * BLOCK;
        self.raw.resize(self.start + n, 0);
    }

    /// The contents, starting on a block boundary.
    pub fn data(&mut self) -> &[u8] {
        loop {
            let off = self.raw.as_ptr().align_offset(BLOCK);
            if off == self.start {
                break;
            }
            let n = self.len();
            if self.raw.capacity() < off + n {
                // Growing moves the vector; measure its alignment again.
                self.raw.reserve(off + n + BLOCK - self.raw.len());
                continue;
            }
            if off > self.start {
                self.raw.resize(off + n, 0);
            }
            self.raw.copy_within(self.start..self.start + n, off);
            self.raw.truncate(off + n);
            self.start = off;
        }
        &self.raw[self.start..]
    }

    /// Empties the contents, keeping the allocation.
    pub fn clear(&mut self) {
        self.raw.truncate(self.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_survive_growth_and_start_aligned() {
        let mut b = AlignedBuf::default();
        for round in 0..4 {
            b.clear();
            for i in 0..(10_000 * (round + 1)) {
                b.vec().push(i as u8);
            }
            b.pad();
            let n = b.len();
            assert_eq!(n % BLOCK, 0);
            let d = b.data();
            assert_eq!(d.as_ptr().align_offset(BLOCK), 0);
            assert_eq!(d.len(), n);
            assert!(d[..10_000].iter().enumerate().all(|(i, &v)| v == i as u8));
        }
        b.clear();
        assert!(b.is_empty());
    }

    #[test]
    fn a_large_append_into_reserved_room_stays_where_it_is() {
        for before in [0, 1, 100, 5_000] {
            let mut b = AlignedBuf::default();
            b.vec().resize(before, 7);
            b.reserve(1 << 20);
            let there = b.vec().as_ptr() as usize;
            b.vec().extend_from_slice(&vec![8; 1 << 20]);
            b.pad();
            let d = b.data();
            assert_eq!(d.as_ptr().align_offset(BLOCK), 0);
            assert!(d[..before].iter().all(|v| *v == 7) && d[before] == 8);
            assert_eq!(b.vec().as_ptr() as usize, there);
        }
    }
}
