//! When dead rows alone are worth a merge (decision OQ-95): nothing else may ever be written to the
//! bucket, and there is no `VACUUM` to run.
//!
//! A merge is due once keeping the dead bytes has cost what the merge costs, and in any case
//! [`DeadRows::within`] after the first of them. Both follow from the manifest alone: a file's directory
//! counts its dead entries ([`pscale_sst::meta::Counts`]), and its timestamps say since when. So a new leader finds the same
//! time, and nobody keeps a counter.
//!
//! How many bytes are dead is an estimate, a delete being taken to hide a row of its database's average
//! size, and it can be wrong by any factor. So it brings a merge forward only. The limit holds for every
//! file that may hide something, also by a put, of which no file says whether it replaced a row. A bucket
//! that is written to is so merged once in that time at least, even if nothing in it was dead.
//!
//! A merge must leave nothing due at its own horizon, or merges would never end. What it can't take
//! away therefore doesn't count: files with commits above the horizon, and revoked databases.

use super::plan::{hull, l0_files};
use super::{Job, key_ok};
use pscale_clock::Timestamp;
use pscale_sst::Keyring;
use pscale_sst::manifest::{SstEntry, SstSet};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::time::Duration;

/// When dead rows start a merge of all of a bucket's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeadRows {
    /// `storage.dead_within`: how long after a row died the merge that drops it starts, at the latest.
    /// [`Duration::MAX`] is no limit.
    pub within: Duration,
    /// What a merge and stored bytes cost.
    pub prices: Prices,
}

impl Default for DeadRows {
    fn default() -> Self {
        DeadRows {
            // A day less than the week in which the bytes are to be gone: the merge may have to wait
            // for its turn, and its inputs stay for `storage.retire_after`.
            within: Duration::from_secs(6 * 24 * 3600),
            prices: Prices::default(),
        }
    }
}

/// Prices in millionths of the price of a core for a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prices {
    /// A GET.
    pub get: u64,
    /// A PUT.
    pub put: u64,
    /// 10⁹ bytes stored for a day. 0: dead bytes start no merge for their price.
    pub gb_day: u64,
    /// The core time to merge 1 GiB.
    pub merge_gib: u64,
}

impl Default for Prices {
    /// S3's list prices, against a core at $0.0000095 a second.
    fn default() -> Self {
        Prices {
            get: 40_000,
            put: 500_000,
            gb_day: 80_000_000,
            merge_gib: 4_000_000,
        }
    }
}

/// Bytes a merge reads with one GET, and writes with one PUT.
const READ: u64 = 4 << 20;
const WRITE: u64 = 16 << 20;
/// Bytes times microseconds in a GB kept for a day.
const GB_DAY: u128 = 1_000_000_000 * 24 * 3600 * 1_000_000;

impl Prices {
    /// Of merging `files`: two reads a file for what finds its rows, its blocks, the outputs
    /// and the manifest.
    pub(super) fn merge<'a>(&self, files: impl ExactSizeIterator<Item = &'a SstEntry>) -> u128 {
        let count = files.len() as u64;
        let bytes: u64 = files.map(|e| e.meta.object_len).sum();
        let gets = 2 * count + bytes.div_ceil(READ);
        let puts = bytes.div_ceil(WRITE) + 1;
        let cores = (u128::from(bytes) * u128::from(self.merge_gib)) >> 30;
        cores + u128::from(gets) * u128::from(self.get) + u128::from(puts) * u128::from(self.put)
    }
}

/// `part` of `of` things that take `bytes` together: all of them if it is more.
fn share(bytes: u64, part: u32, of: u64) -> u64 {
    let part = u64::from(part).min(of);
    (u128::from(bytes) * u128::from(part) / u128::from(of.max(1))) as u64
}

/// Live bytes and rows of one database in the files below.
#[derive(Clone, Copy, Debug, Default)]
struct Below {
    bytes: u64,
    rows: u64,
}

impl Below {
    /// Takes off `rows` of them, now hidden. Returns their bytes.
    fn hide(&mut self, rows: u32) -> u64 {
        let bytes = share(self.bytes, rows, self.rows);
        self.bytes -= bytes;
        self.rows = self.rows.saturating_sub(rows.into());
        bytes
    }
}

/// Every database of `set`; none for one that has rows under a key version that is revoked.
fn readable(set: &SstSet, keys: &dyn Keyring) -> BTreeMap<u64, Option<Below>> {
    let mut out: BTreeMap<u64, (u32, Option<Below>)> = BTreeMap::new();
    for e in &set.ssts {
        for r in &e.meta.dbs {
            let open = || key_ok(keys, &e.meta, r.db_id, r.key_version).unwrap_or(false);
            match out.entry(r.db_id) {
                Entry::Vacant(v) => {
                    v.insert((r.key_version, open().then(Below::default)));
                }
                Entry::Occupied(mut o) => {
                    let (version, below) = o.get_mut();
                    if *version != r.key_version && below.is_some() {
                        *version = r.key_version;
                        *below = open().then(Below::default);
                    }
                }
            }
        }
    }
    out.into_iter()
        .map(|(db, (_, below))| (db, below))
        .collect()
}

/// What one file makes dead, in itself and below.
#[derive(Clone, Copy, Debug)]
struct Waste {
    /// Since when, in microseconds.
    since: u64,
    /// The file's newest commit: a snapshot below it may need what the file hides.
    newest: u64,
    /// Bytes that are dead, as far as one can tell. 0 if only its puts may have replaced rows.
    bytes: u64,
}

/// What of a set's files is dead, or may be: all that says when a merge for it is due.
#[derive(Clone, Debug, Default)]
pub struct Dead {
    /// Oldest first.
    waste: Vec<Waste>,
    /// What the merge costs.
    merge: u128,
}

impl Dead {
    /// Looks at every row of every directory. A database that `keys` can't open in one of the files doesn't
    /// count: a merge leaves it in place.
    pub fn of(set: &SstSet, prices: &Prices, keys: &dyn Keyring) -> Self {
        // The run, then L0 by age; files side by side hide nothing of one another.
        let mut levels: BTreeMap<(bool, u64), Vec<&SstEntry>> = BTreeMap::new();
        for e in &set.ssts {
            let at = (e.level == 0, if e.level == 0 { e.seq } else { 0 });
            levels.entry(at).or_default().push(e);
        }
        // Of each database that is open: what is live in the files below.
        let mut below = readable(set, keys);
        let mut waste = Vec::with_capacity(set.ssts.len());
        let mut live: Vec<(u64, Below)> = Vec::new();
        for ((l0, _), files) in levels {
            for e in files {
                let ts = if l0 { e.meta.min_ts } else { e.meta.max_ts };
                let (mut bytes, mut any) = (0, false);
                for r in &e.meta.dbs {
                    let Some(Some(below)) = below.get_mut(&r.db_id) else {
                        continue;
                    };
                    let own = share(r.data_len(), r.counts.dead, r.counts.entries.into());
                    let rows = u64::from(r.counts.entries - r.counts.dead);
                    any |= r.counts.dead > 0 || (rows > 0 && below.rows > 0);
                    bytes += own + below.hide(r.counts.hides);
                    let bytes = r.data_len() - own;
                    live.push((r.db_id, Below { bytes, rows }));
                }
                if any {
                    waste.push(Waste {
                        since: Timestamp::from_u64(ts).micros(),
                        newest: e.meta.max_ts,
                        bytes,
                    });
                }
            }
            for (db, l) in live.drain(..) {
                if let Some(Some(b)) = below.get_mut(&db) {
                    b.bytes += l.bytes;
                    b.rows += l.rows;
                }
            }
        }
        waste.sort_by_key(|w| w.since);
        Dead {
            waste,
            merge: prices.merge(set.ssts.iter()),
        }
    }

    /// When, in microseconds, a merge at `horizon` is due; none if there is nothing it may drop, or no
    /// rule that calls for it.
    pub fn due(&self, rules: &DeadRows, horizon: u64) -> Option<u64> {
        // Keeping them costs `gb_day` for each `GB_DAY`, and so the merge's price once their bytes times
        // their ages are this.
        let paid = (self.merge * GB_DAY).checked_div(u128::from(rules.prices.gb_day));
        let (mut bytes, mut weighted) = (0, 0);
        let mut at = None;
        for w in self.waste.iter().filter(|w| w.newest <= horizon) {
            let within = u64::try_from(rules.within.as_micros()).unwrap_or(u64::MAX);
            let mut by = u128::from(*at.get_or_insert(w.since.saturating_add(within)));
            bytes += u128::from(w.bytes);
            weighted += u128::from(w.bytes) * u128::from(w.since);
            // The younger ones only bring it nearer: the least over all is where it is reached.
            if let Some(paid) = paid.filter(|_| bytes > 0) {
                by = by.min((paid + weighted).div_ceil(bytes));
            }
            at = Some(by as u64);
        }
        at.filter(|&at| at < u64::MAX)
    }
}

/// The merge that drops them: all of the bucket's files into its run, so that nothing older is left
/// out. None if L0 has more files than one job takes; those are merged for their number.
pub fn whole(set: &SstSet, l0_files_max: usize, horizon: u64) -> Option<Job> {
    if set.ssts.is_empty() || l0_files(set) > l0_files_max {
        return None;
    }
    let level = set.ssts.iter().map(|e| e.level).filter(|&l| l > 0).min();
    Some(Job {
        inputs: set.ssts.clone(),
        range: hull(set.ssts.iter()),
        horizon,
        bottom: true,
        level: level.unwrap_or(1),
        seq: 0,
    })
}
