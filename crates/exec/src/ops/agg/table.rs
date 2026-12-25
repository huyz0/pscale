//! The group table: open addressing with linear probing over a power of
//! two of slots, each 0 (empty) or a group number plus one; each group's
//! full hash is kept, so growing rehashes nothing and a probe compares
//! keys only where the hashes are equal.

/// Groups found by hash, key equality decided by the caller.
#[derive(Default)]
pub(in crate::ops) struct GroupTable {
    slots: Vec<u32>,
    hashes: Vec<u64>,
}

impl GroupTable {
    /// The number of groups.
    pub(in crate::ops) fn len(&self) -> usize {
        self.hashes.len()
    }

    /// The hash of group `g`'s key.
    pub(in crate::ops) fn hash(&self, g: usize) -> u64 {
        self.hashes[g]
    }

    /// Bytes held: slots and hashes.
    pub(in crate::ops) fn bytes(&self) -> usize {
        self.slots.capacity() * 4 + self.hashes.capacity() * 8
    }

    /// Makes room for `groups` groups without growing during inserts,
    /// telling `charge` the bytes first so a budget can refuse them.
    pub(in crate::ops) fn reserve(
        &mut self,
        groups: usize,
        charge: impl FnOnce(usize) -> crate::error::Result<()>,
    ) -> crate::error::Result<()> {
        let slots = (groups * 2).next_power_of_two().max(16);
        let grow_slots = slots > self.slots.len();
        let hashes = if groups > self.hashes.capacity() {
            groups.max(2 * self.hashes.capacity())
        } else {
            self.hashes.capacity()
        };
        let grow_hashes = hashes > self.hashes.capacity();
        let more =
            if grow_slots { slots * 4 } else { 0 } + if grow_hashes { hashes * 8 } else { 0 };
        if more == 0 {
            return Ok(());
        }
        charge(more)?;
        self.hashes.reserve_exact(hashes - self.hashes.len());
        if grow_slots {
            self.rehash(slots);
        }
        Ok(())
    }

    /// The group whose key hashes to `h` and satisfies `eq`, or a new
    /// group numbered `len()`; true when new.
    #[inline]
    pub(in crate::ops) fn find_or_insert(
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

    /// The group whose key hashes to `h` and satisfies `eq`, if there is one.
    #[inline]
    pub(in crate::ops) fn find(&self, h: u64, mut eq: impl FnMut(u32) -> bool) -> Option<u32> {
        let mask = self.slots.len().checked_sub(1)?;
        let mut at = (h as usize) & mask;
        loop {
            let g = self.slots[at].checked_sub(1)?;
            if self.hashes[g as usize] == h && eq(g) {
                return Some(g);
            }
            at = (at + 1) & mask;
        }
    }

    /// Doubles the slots (at least 16) and places every group again.
    fn grow(&mut self) {
        self.rehash((self.slots.len() * 2).max(16));
    }

    /// `n` slots, a power of two, with every group placed again.
    fn rehash(&mut self, n: usize) {
        self.slots = Vec::new();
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

#[cfg(test)]
mod tests {
    use super::GroupTable;

    /// `reserve` charges the slots or the hashes that grow whole, as the
    /// old ones are there until the values have moved (the aggregate
    /// resizes its reservation to the bytes held after each batch); inserts up to the reserved count never grow it uncharged.
    #[test]
    fn reserve_charges_its_growth_and_new_slots_whole() {
        let mut t = GroupTable::default();
        let mut groups = 0usize;
        for round in 0..40 {
            groups += 1 + round * 37 % 300;
            let (before, old_slots) = (t.bytes(), t.slots.len() * 4);
            let old_hashes = t.hashes.capacity() * 8;
            let mut call = 0;
            t.reserve(groups, |b| {
                call += b;
                Ok(())
            })
            .unwrap();
            let rehashed = if t.slots.len() * 4 != old_slots {
                old_slots
            } else {
                0
            };
            let moved = if t.hashes.capacity() * 8 != old_hashes {
                old_hashes
            } else {
                0
            };
            assert_eq!(call, t.bytes() - before + rehashed + moved, "round {round}");
            let held = t.bytes();
            while t.len() < groups {
                let h = (t.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                assert!(t.find_or_insert(h, |_| false).1);
            }
            assert_eq!(t.bytes(), held, "round {round}: inserts grew it");
        }
    }
}
