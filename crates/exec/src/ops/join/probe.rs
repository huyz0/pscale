//! Probing: the candidate right rows of each left row, by hash chain or,
//! for a nested loop, every right row.

use super::{Join, NONE};
use crate::ops::{OUT_ROWS, hash};

impl Join<'_> {
    /// The first right row in the chain of the left row at `rows[i]`.
    pub(super) fn first(&self, i: usize) -> u32 {
        let b = &self.build;
        if !self.right_keys.is_empty() {
            b.heads[(self.phashes[i] as usize) & (b.heads.len() - 1)]
        } else if b.rows > 0 {
            0
        } else {
            NONE
        }
    }

    /// The right row after `c` in its chain.
    pub(super) fn after(&self, c: u32) -> u32 {
        let b = &self.build;
        if !self.right_keys.is_empty() {
            b.next[c as usize]
        } else if (c as usize) + 1 < b.rows {
            c + 1
        } else {
            NONE
        }
    }

    /// Whether right row `c` has the keys of the left row at `rows[i]` (a
    /// null left key matching no right row, whose keys are never null).
    pub(super) fn hit(&self, i: usize, c: u32) -> bool {
        let (b, r) = (&self.build, c as usize);
        self.right_keys.is_empty()
            || (b.hashes[r] == self.phashes[i]
                && b.keys
                    .iter()
                    .enumerate()
                    .all(|(n, k)| hash::eq_at(self.pkey(n), self.rows[i] as usize, k, r)))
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
                    self.pr.push(c);
                }
                c = self.after(c);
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
                        self.pr.push(c);
                        took += 1;
                    }
                    c = self.after(c);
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
