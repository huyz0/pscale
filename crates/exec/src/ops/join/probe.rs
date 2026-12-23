//! Probing: the candidate right rows of each left row, by hash slot or,
//! for a nested loop, every right row. A cursor is a position in the
//! slot's run of rows (for a nested loop, the right row itself).

use super::{Build, Join, NONE};
use crate::batch::BATCH_ROWS;
use crate::ops::{OUT_ROWS, hash};

impl Join {
    /// Of the rows selected, which match none of the right's, leaves those of `NOT IN`: a null key
    /// on either side may be equal to any.
    pub(super) fn certain(&mut self) {
        let mut sel = std::mem::take(&mut self.sel);
        match self.build.null {
            true => sel.clear(),
            false => sel.retain(|&l| self.pkey(0).is_valid(l as usize)),
        }
        self.sel = sel;
    }

    /// The end of the candidates of the left row at `rows[i]`: its slot's
    /// last position plus one, or, for a nested loop, the right row count.
    fn end(&self, i: usize) -> u32 {
        let b = &self.build;
        if self.right_keys.is_empty() {
            b.rows as u32
        } else {
            b.starts[((self.phashes[i] as usize) & (b.starts.len() - 2)) + 1]
        }
    }

    /// The first candidate position of the left row at `rows[i]`.
    pub(super) fn first(&self, i: usize) -> u32 {
        let b = &self.build;
        let p = if self.right_keys.is_empty() {
            0
        } else {
            b.starts[(self.phashes[i] as usize) & (b.starts.len() - 2)]
        };
        if p < self.end(i) { p } else { NONE }
    }

    /// The candidate position after `p` of the left row at `rows[i]`.
    pub(super) fn after(&self, i: usize, p: u32) -> u32 {
        if p + 1 < self.end(i) { p + 1 } else { NONE }
    }

    /// The right row at candidate position `p`.
    pub(super) fn right(&self, p: u32) -> u32 {
        if self.right_keys.is_empty() {
            p
        } else {
            self.build.order[p as usize]
        }
    }

    /// Whether the right row at position `p` has the keys of the left row
    /// at `rows[i]` (a null left key matching no right row, whose keys are
    /// never null).
    pub(super) fn hit(&self, i: usize, p: u32) -> bool {
        let b = &self.build;
        self.right_keys.is_empty()
            || (b.hashes[p as usize] == self.phashes[i] && {
                let r = b.order[p as usize] as usize;
                b.keys
                    .iter()
                    .enumerate()
                    .all(|(n, k)| hash::eq_at(self.pkey(n), self.rows[i] as usize, k, r))
            })
    }

    /// Fills `pl`/`pr` with up to `OUT_ROWS` matching pairs from the
    /// cursor on; false when the batch has none left.
    pub(super) fn candidates(&mut self) -> bool {
        self.pl.clear();
        self.pr.clear();
        while self.at < self.rows.len() && self.pl.len() < OUT_ROWS {
            let mut c = if self.chain != NONE {
                self.chain
            } else {
                self.first(self.at)
            };
            while c != NONE && self.pl.len() < OUT_ROWS {
                if self.hit(self.at, c) {
                    self.pl.push(self.rows[self.at]);
                    self.pr.push(self.right(c));
                }
                c = self.after(self.at, c);
            }
            if c != NONE {
                self.chain = c;
                break;
            }
            self.chain = NONE;
            self.at += 1;
        }
        !self.pl.is_empty()
    }

    /// For a semi or anti join: fills `pl`/`pr` with the next matching
    /// right rows of each left row still open (no pair kept, chain not
    /// done), up to `OUT_ROWS / open` each (one each with no residual, as
    /// any match decides), each row's pairs together and in chain order;
    /// false when every row is decided.
    pub(super) fn tries(&mut self) -> bool {
        self.pl.clear();
        self.pr.clear();
        loop {
            let (rows, matched, tried) = (&self.rows, &self.matched, &self.tried);
            self.open
                .retain(|&i| tried[i as usize] != NONE && !matched[rows[i as usize] as usize]);
            if self.open.is_empty() {
                return false;
            }
            let each = if self.residual.is_some() {
                (OUT_ROWS / self.open.len()).max(1)
            } else {
                1
            };
            for n in 0..self.open.len() {
                if self.pl.len() >= OUT_ROWS {
                    break;
                }
                let i = self.open[n] as usize;
                let (mut c, mut took) = (self.tried[i], 0);
                while c != NONE && took < each && self.pl.len() < OUT_ROWS {
                    if self.hit(i, c) {
                        self.pl.push(self.rows[i]);
                        self.pr.push(self.right(c));
                        took += 1;
                    }
                    c = self.after(i, c);
                }
                self.tried[i] = c;
            }
            if !self.pl.is_empty() {
                return true;
            }
        }
    }

    /// Fills `pl`/`pr` with up to `OUT_ROWS` left rows no pair kept, each
    /// with the null right row; false when none are left.
    pub(super) fn null_extend(&mut self) -> bool {
        self.pl.clear();
        self.pr.clear();
        let null = self.build.rows as u32;
        while self.tail < self.rows.len() && self.pl.len() < OUT_ROWS {
            let l = self.rows[self.tail];
            if !self.matched[l as usize] {
                self.pl.push(l);
                self.pr.push(null);
            }
            self.tail += 1;
        }
        !self.pl.is_empty()
    }
}

impl Build {
    /// Lays the rows out by hash slot (`slots` of them, a power of two),
    /// each hash cut to `mask`. Hashed twice, a chunk at a time, so no
    /// row-order copy of the hashes is held beside them: the caller has
    /// charged the starts, order and hashes, and a chunk of row numbers
    /// and of hashes.
    pub(super) fn slot(&mut self, slots: usize, mask: u64) {
        let n = self.rows;
        self.starts = vec![0; slots + 1];
        self.order = vec![0; n];
        self.hashes = vec![0; n];
        let mut at: Vec<u32> = Vec::with_capacity(BATCH_ROWS);
        let mut chunk: Vec<u64> = Vec::with_capacity(BATCH_ROWS);
        let mut hashed = |start: usize, chunk: &mut Vec<u64>| {
            let end = (start + BATCH_ROWS).min(n);
            at.clear();
            at.extend(start as u32..end as u32);
            chunk.clear();
            chunk.resize(end - start, 0);
            for k in &self.keys {
                hash::hash_column(k, &at, chunk);
            }
            for h in chunk.iter_mut() {
                *h = hash::finish(*h) & mask;
            }
        };
        // Each slot's end: its count, summed.
        for start in (0..n).step_by(BATCH_ROWS) {
            hashed(start, &mut chunk);
            for &h in &chunk {
                self.starts[(h as usize) & (slots - 1)] += 1;
            }
        }
        let mut sum = 0;
        for s in &mut self.starts[..slots] {
            sum += *s;
            *s = sum;
        }
        self.starts[slots] = sum;
        // Each row placed before the rows already in its slot, so a
        // chain runs newest first as Postgres's hash buckets do: a semi
        // join stops at the same pair. The slots' ends become starts.
        for start in (0..n).step_by(BATCH_ROWS) {
            hashed(start, &mut chunk);
            for (i, &h) in chunk.iter().enumerate() {
                let s = &mut self.starts[(h as usize) & (slots - 1)];
                *s -= 1;
                self.order[*s as usize] = (start + i) as u32;
                self.hashes[*s as usize] = h;
            }
        }
    }
}
