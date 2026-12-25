//! `DISTINCT` inside an aggregate (`count(DISTINCT x)`): each group sees
//! each argument value once. Postgres sorts every group's values and
//! drops equal neighbours; here a hash set of `(group, value)` pairs keeps
//! the rows whose pair is new, with the group keys' equality (`-0 = 0`,
//! every `NaN` one value, numerics by value). Null arguments are dropped
//! too: every aggregate with an argument skips them.

use super::table::GroupTable;
use crate::batch::{Column, Sel};
use crate::error::Result;
use crate::ops::hash;
use crate::types::SqlType;

/// The values each group has seen.
pub(in crate::ops) struct Distinct {
    table: GroupTable,
    /// Entry `e`'s value and group.
    values: Column,
    groups: Vec<u32>,
    hashes: Vec<u64>,
}

impl Distinct {
    pub(in crate::ops) fn new(ty: SqlType) -> Result<Distinct> {
        Ok(Distinct {
            table: GroupTable::default(),
            values: Column::with_capacity(ty, 0)?,
            groups: Vec::new(),
            hashes: Vec::new(),
        })
    }

    /// Whether each of `rows` of `arg` is a value of group 0.
    pub(in crate::ops) fn find(&mut self, arg: &Column, rows: &[u32], found: &mut Vec<bool>) {
        self.hashes.clear();
        self.hashes.resize(rows.len(), 0);
        hash::hash_column(arg, rows, &mut self.hashes);
        found.clear();
        let each = rows.iter().zip(&self.hashes);
        found.extend(each.map(|(&r, &h)| {
            let same = |e: u32| hash::eq_at(arg, r as usize, &self.values, e as usize);
            let h = hash::finish(hash::with_group(h, 0));
            arg.is_valid(r as usize) && self.table.find(h, same).is_some()
        }));
    }

    /// Bytes held.
    pub(in crate::ops) fn bytes(&self) -> usize {
        self.table.bytes() + self.values.heap_bytes() + self.groups.capacity() * 4
    }

    /// Writes to `kept` the rows of `rows` whose argument is not null and
    /// whose `(gid[row], arg[row])` pair is new; their values are kept.
    /// Room is charged through `charge` before it is taken. Only the hash
    /// bits in `mask` are used (all but in tests forcing collisions).
    pub(in crate::ops) fn keep_new(
        &mut self,
        mask: u64,
        arg: &Column,
        rows: &[u32],
        gid: &[u32],
        kept: &mut Vec<u32>,
        charge: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        kept.clear();
        let committed = self.table.len();
        self.table.reserve(committed + rows.len(), &mut *charge)?;
        self.values
            .reserve_for(arg, Sel::Some(rows), &mut *charge)?;
        debug_assert_eq!(self.groups.len(), committed);
        // `groups` holds one entry per committed value: room for every row,
        // grown by doubling, is charged and then taken exactly, so no push
        // reallocates uncharged.
        let cap = self.groups.capacity();
        let needed = committed + rows.len();
        if needed > cap {
            let to = needed.max(2 * cap);
            charge((to - cap) * 4)?;
            self.groups.reserve_exact(to - committed);
        }
        self.hashes.clear();
        self.hashes.resize(rows.len(), 0);
        hash::hash_column(arg, rows, &mut self.hashes);
        let (values, groups) = (&self.values, &mut self.groups);
        for (&r, &h) in rows.iter().zip(&self.hashes) {
            let i = r as usize;
            if !arg.is_valid(i) {
                continue;
            }
            let g = gid[i];
            let (_, new) =
                self.table
                    .find_or_insert(hash::finish(hash::with_group(h, g)) & mask, |e| {
                        let e = e as usize;
                        if e < committed {
                            groups[e] == g && hash::eq_at(arg, i, values, e)
                        } else {
                            let j = kept[e - committed] as usize;
                            gid[j] == g && hash::eq_at(arg, i, arg, j)
                        }
                    });
            if new {
                kept.push(r);
            }
        }
        for &r in kept.iter() {
            self.groups.push(gid[r as usize]);
        }
        self.values.extend_from(arg, Sel::Some(kept))
    }
}
