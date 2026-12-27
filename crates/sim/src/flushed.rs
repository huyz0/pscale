//! What a log store writes in one flush: its own bytes, and between them large ones that others keep
//! too and that are not copied before they are written.

use std::io;

use bytes::Bytes;

use crate::AlignedBuf;

/// What direct I/O writes at the least.
const BLOCK: usize = 4096;

/// What is written at once if some of it is lent.
const PIECE: usize = 1 << 20;

/// The contents of one flush (see the module docs).
#[derive(Debug, Default)]
pub struct FlushBuf {
    own: AlignedBuf,
    /// Bytes behind the first so many own ones, in order.
    lent: Vec<(usize, Bytes)>,
    lent_len: usize,
}

impl FlushBuf {
    /// The vector to append own bytes to; those before the current contents are not data.
    pub fn vec(&mut self) -> &mut Vec<u8> {
        self.own.vec()
    }

    /// Appends `bytes` without a copy.
    pub fn lend(&mut self, bytes: Bytes) {
        self.lent_len += bytes.len();
        self.lent.push((self.own.len(), bytes));
    }

    /// Makes room for `n` more own bytes ([`AlignedBuf::reserve`]).
    pub fn reserve(&mut self, n: usize) {
        self.own.reserve(n);
    }

    /// Whether nothing was appended since the last clear.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes appended since the last clear.
    pub fn len(&self) -> usize {
        self.own.len() + self.lent_len
    }

    /// The bytes of them that this keeps itself.
    pub fn own_len(&self) -> usize {
        self.own.len()
    }

    /// Pads the contents with zeros to a whole number of blocks.
    pub fn pad(&mut self) {
        let n = self.len().next_multiple_of(BLOCK) - self.len();
        let to = self.own.vec().len() + n;
        self.own.vec().resize(to, 0);
    }

    /// Hands the contents to `write` in order, each part with where it starts in them: whole blocks that
    /// start on a block's boundary, if the contents are padded.
    pub fn write(&mut self, mut write: impl FnMut(u64, &[u8]) -> io::Result<()>) -> io::Result<()> {
        if self.lent.is_empty() {
            return write(0, self.own.data());
        }
        let own = self.own.data();
        let mut piece = AlignedBuf::default();
        piece.reserve(PIECE); // ALLOC: one piece
        let mut at = 0;
        let mut put = |mut bytes: &[u8]| {
            while !bytes.is_empty() {
                let (now, rest) = bytes.split_at(bytes.len().min(PIECE - piece.len()));
                piece.vec().extend_from_slice(now);
                bytes = rest;
                if piece.len() == PIECE {
                    write(at, piece.data())?;
                    at += PIECE as u64;
                    piece.clear();
                }
            }
            Ok::<_, io::Error>(())
        };
        let mut done = 0;
        for (behind, lent) in &self.lent {
            put(&own[done..*behind])?;
            put(lent)?;
            done = *behind;
        }
        put(&own[done..])?;
        match piece.is_empty() {
            true => Ok(()),
            false => write(at, piece.data()),
        }
    }

    /// Lets go of what was lent: only the own bytes are left.
    pub fn unlend(&mut self) {
        self.lent.clear();
        self.lent_len = 0;
    }

    /// Empties the contents, keeping the allocation of the own ones.
    pub fn clear(&mut self) {
        self.own.clear();
        self.unlend();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it writes, and in how many parts.
    fn written(b: &mut FlushBuf) -> (Vec<u8>, usize) {
        let (mut all, mut parts) = (Vec::new(), 0);
        b.write(|at, part| {
            assert_eq!((at as usize, part.len() % BLOCK), (all.len(), 0));
            assert_eq!(part.as_ptr().align_offset(BLOCK), 0);
            all.extend_from_slice(part);
            parts += 1;
            Ok(())
        })
        .unwrap();
        (all, parts)
    }

    #[test]
    fn lent_bytes_lie_between_the_own_ones() {
        let mut b = FlushBuf::default();
        for (large, parts) in [(10, 1), (PIECE - 9, 1), (PIECE, 2), (3 * PIECE + 5, 4)] {
            let lent = Bytes::from((0..large).map(|i| i as u8).collect::<Vec<_>>());
            let mut want = Vec::new();
            for own in [&b"ab"[..], b"", b"cdefg"] {
                b.vec().extend_from_slice(own);
                want.extend_from_slice(own);
                if own.len() < 5 {
                    let part = lent.slice(..large / 2);
                    want.extend_from_slice(&part);
                    b.lend(part);
                }
            }
            assert_eq!((b.len(), b.own_len()), (want.len(), 7));
            b.pad();
            want.resize(want.len().next_multiple_of(BLOCK), 0);
            assert_eq!((b.len(), b.is_empty()), (want.len(), false));
            assert_eq!(written(&mut b), (want, parts), "{large}");
            b.clear();
            assert!(b.is_empty());
        }
        b.vec().push(1);
        b.pad();
        assert_eq!(written(&mut b).0.len(), BLOCK);
    }

    #[test]
    fn a_failed_part_is_the_last() {
        let mut b = FlushBuf::default();
        b.lend(Bytes::from(vec![1; 3 * PIECE]));
        let mut parts = 0;
        let r = b.write(|_, _| {
            parts += 1;
            Err(io::Error::other("full"))
        });
        assert_eq!((r.unwrap_err().to_string(), parts), ("full".into(), 1));
    }
}
