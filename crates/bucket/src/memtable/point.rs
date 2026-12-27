//! Reads of one key, and of many at once.

use pscale_clock::Timestamp;

use super::{Memtable, TOGETHER, VersionRef, ask_newest, version_ref, visible};

impl Memtable {
    /// The newest version of `key` committed at or before `ts`.
    pub fn get(&self, key: &[u8], ts: Timestamp) -> Option<VersionRef<'_>> {
        if let Some(found) = self.sheets.alone(key) {
            return found.filter(|v| v.ts <= ts);
        }
        let found = self.keys.get(key).and_then(|chain| visible(chain, ts));
        found.or_else(|| self.sheets.get(key).filter(|v| v.ts <= ts))
    }

    /// [`Memtable::get`] of each of `keys`, up to [`TOGETHER`], in much less time than one by one:
    /// puts into `seen` those it has.
    pub fn get_many<'a>(
        &'a self,
        keys: &[&[u8]],
        ts: Timestamp,
        seen: &mut [Option<VersionRef<'a>>],
    ) {
        // Keys that are asked for together are of one table as a rule: what the first one tells saves the
        // others a way through the tree for nothing.
        let is_filled = { keys.first() }.is_some_and(|key| self.sheets.alone(key).is_some());
        if is_filled && !self.sheets.get_many(keys, ts, seen, true) {
            return;
        }
        let mut found = [None; TOGETHER];
        self.keys.get_many(keys, &mut found, ask_newest);
        for (seen, chain) in seen.iter_mut().zip(found) {
            *seen = seen.or_else(|| visible(chain?, ts));
        }
        self.sheets.get_many(keys, ts, seen, false);
    }

    /// The newest version of `key`, whatever its timestamp.
    pub fn latest(&self, key: &[u8]) -> Option<VersionRef<'_>> {
        if let Some(found) = self.sheets.alone(key) {
            return found;
        }
        let found = self.keys.get(key).and_then(|chain| chain.last());
        found.map(version_ref).or_else(|| self.sheets.get(key))
    }
}
