//! Which indexes stand for themselves, and which are a part of another.

use pscale_sql::IndexDef;

use super::Snapshot;
use crate::table::Table;

/// The index of its parent that index `id` of partition `t` is a part of.
fn part_of(t: &Table, id: u32) -> Option<u32> {
    let all = t.part.as_ref()?.indexes.iter();
    { all }.find(|(_, own)| *own == id).map(|(of, _)| *of)
}

impl Snapshot {
    /// Its indexes that are not unique, by id, but for those of partitions that are a part of another.
    pub fn plain_indexes(&self) -> impl Iterator<Item = u32> {
        let all = self.defined.ids.values().flat_map(|t| {
            let is_part = |i: &&IndexDef| part_of(t, i.id).is_some();
            t.def.indexes.iter().filter(move |i| !is_part(i))
        });
        all.filter(|i| !i.unique).map(|i| i.id)
    }

    /// The indexes of partitions that are a part of another, each with that, which is of no partition itself.
    pub fn index_parts(&self) -> impl Iterator<Item = (u32, u32)> {
        let parts = self.defined.ids.values().filter_map(|t| t.part.as_ref());
        parts.flat_map(|p| {
            p.indexes.iter().map(|(of, own)| {
                let (mut at, mut of) = (p.parent, *of);
                while let Some(t) = self.by_id(at)
                    && let Some(above) = part_of(t, of)
                {
                    (at, of) = (t.part.as_ref().map_or(0, |p| p.parent), above);
                }
                (*own, of)
            })
        })
    }
}
