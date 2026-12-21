//! The group table: open addressing with linear probing over a power of
//! two of slots, each 0 (empty) or a group number plus one; each group's
//! full hash is kept, so growing rehashes nothing and a probe compares
//! keys only where the hashes are equal.

/// Groups found by hash, key equality decided by the caller.
#[derive(Default)]
pub(super) struct GroupTable {
    slots: Vec<u32>,
    hashes: Vec<u64>,
}

impl GroupTable {
    /// The number of groups.
    pub(super) fn len(&self) -> usize {
        self.hashes.len()
    }

    /// Bytes held: slots and hashes.
    pub(super) fn bytes(&self) -> usize {
        self.slots.capacity() * 4 + self.hashes.capacity() * 8
    }

    /// The group whose key hashes to `h` and satisfies `eq`, or a new
    /// group numbered `len()`; true when new.
    #[inline]
    pub(super) fn find_or_insert(
        &mut self,
        h: u64,
        mut eq: impl FnMut(u32) -> bool,
    ) -> (u32, bool) {
        if (self.hashes.len() + 1) * 2 > self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut at = (h as usize) & mask;
        loop {
            match self.slots[at] {
                0 => {
                    let g = self.hashes.len() as u32;
                    self.slots[at] = g + 1;
                    self.hashes.push(h);
                    return (g, true);
                }
                s => {
                    let g = s - 1;
                    if self.hashes[g as usize] == h && eq(g) {
                        return (g, false);
                    }
                }
            }
            at = (at + 1) & mask;
        }
    }

    /// Doubles the slots (at least 16) and places every group again.
    fn grow(&mut self) {
        let n = (self.slots.len() * 2).max(16);
        self.slots.clear();
        self.slots.resize(n, 0);
        let mask = n - 1;
        for (g, &h) in self.hashes.iter().enumerate() {
            let mut at = (h as usize) & mask;
            while self.slots[at] != 0 {
                at = (at + 1) & mask;
            }
            self.slots[at] = g as u32 + 1;
        }
    }
}
