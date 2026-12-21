//! Compaction of a bucket's SSTs (decision OQ-54).
//!
//! [`plan()`] picks a [`Job`] from an `SstSet`; [`run`] streams its inputs through a k-way merge,
//! drops what no snapshot at or above the job's horizon can see (OQ-54's rules), and writes zstd
//! outputs cut at database prefixes. The caller PUTs each output, then applies
//! [`Outcome::edit`] to the set by the manifest's conditional write.

mod gc;
mod heap;
mod input;
mod output;
mod plan;

pub use plan::{Policy, plan};

use heap::{Head, Heap};
use input::{Chain, Input};
use pscale_sst::codec::Codec;
use pscale_sst::entry::KeyRange;
use pscale_sst::error::{Error, Result};
use pscale_sst::manifest::{DropRange, SstEntry};
use pscale_sst::meta::SstMeta;
use pscale_sst::zone::ZoneExtractor;
use pscale_sst::{Keyring, Sections, Sst, WriterOptions};
use std::collections::BTreeSet;
use std::io::Write;

/// A compaction: which SSTs, over which keys, at which horizon, and where its outputs go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// The input entries, as the set listed them when the job was picked.
    pub inputs: Vec<SstEntry>,
    /// The keys compacted: every input lies inside it.
    pub range: KeyRange,
    /// The horizon. The caller holds its contract (OQ-54): at or below the bucket's GC horizon,
    /// every commit at or below it already in an SST, and commits at or below it refused.
    pub horizon: u64,
    /// True when the inputs are every SST touching `range`: deletes and range tombstones at or
    /// below the horizon may then go.
    pub bottom: bool,
    /// The outputs' level.
    pub level: u8,
    /// The outputs' seq (for L0: the newest input's).
    pub seq: u64,
}

/// How outputs are cut and written, and how much an input holds: at most `window` ×
/// `max_blocks` decoded blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The writer's options; `codec` is zstd for compacted levels (OQ-17).
    pub writer: WriterOptions,
    /// An output closes at the first database boundary past this many bytes.
    pub target_bytes: u64,
    /// An output closes at the first key past this many bytes, inside a database.
    pub max_bytes: u64,
    /// Reads per round per input, each ≤ 4 MiB.
    pub window: usize,
    /// Blocks per read: with `window`, what bounds an input's decoded bytes (≤ 32 KiB a block
    /// unless one entry is larger), however well its blocks compress.
    pub max_blocks: usize,
}

impl Default for Options {
    /// Pooled buckets' outputs: 16 MiB targets inside OQ-34's 8–32 MiB, one read in flight per
    /// input.
    fn default() -> Self {
        Options {
            writer: WriterOptions {
                codec: Codec::Zstd,
                ..WriterOptions::default()
            },
            target_bytes: 16 << 20,
            max_bytes: 64 << 20,
            window: 1,
            max_blocks: 128,
        }
    }
}

/// Where outputs are written: the caller chooses each one's id (128 random bits in production,
/// a fold record's in a replica) and its sink.
pub trait Outputs {
    /// An output's sink.
    type W: Write;

    /// The next output's id and sink.
    fn next(&mut self) -> Result<(u128, Self::W)>;
}

/// One finished output.
#[derive(Debug)]
pub struct Output<W> {
    /// Its directory, for the manifest.
    pub meta: SstMeta,
    /// The sink its bytes went to, for the caller to PUT.
    pub sink: W,
    /// SHA-256 of its plaintext sections and directory (OQ-21): equal across rebuilds.
    pub digest: [u8; 32],
}

/// What a job did, by version.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Versions read from the inputs.
    pub read: u64,
    /// Versions written.
    pub written: u64,
    /// The same version from two inputs, written once.
    pub duplicates: u64,
    /// Versions no snapshot at or above the horizon sees.
    pub shadowed: u64,
    /// Deletes dropped at the bottom.
    pub deletes: u64,
    /// Versions under a manifest drop.
    pub dropped: u64,
    /// Range tombstones written.
    pub tombstones: u64,
    /// The sum of each input's largest round of decoded blocks: a bound on what the inputs held
    /// at once.
    pub peak_input_bytes: usize,
    /// The most bytes the output writer held, as each output was about to finish.
    pub peak_writer_bytes: usize,
}

/// A finished job: its outputs, the databases it left out, and its manifest edit.
#[derive(Debug)]
pub struct Outcome<W> {
    /// The outputs, in key order.
    pub outputs: Vec<Output<W>>,
    /// Their manifest entries, at the job's level and seq.
    pub entries: Vec<SstEntry>,
    /// Inputs' parts kept live for the databases left out because their keys are revoked.
    pub pins: Vec<SstEntry>,
    /// The databases left out because their keys are revoked.
    pub revoked: Vec<u64>,
    /// Counts.
    pub stats: Stats,
}

impl<W> Outcome<W> {
    /// Applies the job's edit to `set` (`SstSet::replace`): refused if an input is gone.
    pub fn edit(&self, job: &Job, set: &mut pscale_sst::manifest::SstSet) -> Result<()> {
        set.replace(&job.inputs, self.entries.clone(), self.pins.clone())
    }
}

/// A database's rows are left out without a key when a manifest drop covers all of it.
fn dropped_whole(drops: &[DropRange], db: u64) -> bool {
    let set = pscale_sst::manifest::SstSet {
        drops: drops.to_vec(),
        ..Default::default()
    };
    set.drops_database(db)
}

/// True when the keyring can still open and write `db`'s sections in `meta`.
fn key_ok(keys: &dyn Keyring, meta: &SstMeta, db: u64, version: u32) -> Result<bool> {
    let probe = keys
        .sst_cipher(db, version, meta.sst_id)
        .and_then(|_| keys.current_version(db));
    match probe {
        Ok(_) => Ok(true),
        Err(Error::Revoked(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The clip the outputs get: the job's range, widened to database ids if its bounds cannot be
/// sealed key by key (a key-granular range across two databases). The outputs hold only keys
/// inside the range either way.
fn output_entry(job: &Job, meta: SstMeta, keys: &dyn Keyring) -> Result<SstEntry> {
    match SstEntry::new(job.level, job.seq, &job.range, meta.clone(), keys) {
        Err(Error::TooLarge(_)) => {
            let ids = |k: &[u8]| k[..k.len().min(8)].to_vec();
            let end = job
                .range
                .end
                .as_deref()
                .map(|e| pscale_sst::reader::successor(&ids(e)).unwrap_or_default());
            let wide = KeyRange {
                start: ids(&job.range.start),
                end,
            };
            SstEntry::new(job.level, job.seq, &wide, meta, keys)
        }
        r => r,
    }
}

impl<S: Sections> Head for Chain<'_, S> {
    fn head(&self) -> (&[u8], u64) {
        Chain::head(self)
    }
}

/// Where an input may hold data for the job: the hull of its spans (every entry and tombstone
/// lies in one), within the job's range and its clip. Outputs share the job's range as their
/// clip, so the spans, not the clip, tell a run's SSTs apart.
fn extent(job: &Job, e: &pscale_sst::manifest::SstEntry) -> KeyRange {
    let mut spans = e.spans.iter();
    let Some(first) = spans.next() else {
        return KeyRange {
            start: job.range.start.clone(),
            end: Some(job.range.start.clone()),
        };
    };
    let hull = spans.fold(first.clone(), |h, s| KeyRange {
        start: h.start.min(s.start.clone()),
        end: match (h.end, &s.end) {
            (Some(a), Some(b)) => Some(a.max(b.clone())),
            _ => None,
        },
    });
    hull.intersect(&job.range).intersect(&e.clip.bounds())
}

/// Groups the inputs into chains: each L0 SST alone, and the others, a sorted run, into as few
/// chains as their extents allow, each in key order with disjoint extents: one for a sorted run,
/// more only where extents overlap (a large database split across outputs whose span is its
/// whole id range). Returns input indices.
fn chains(job: &Job) -> Vec<Vec<usize>> {
    let (l0, mut run): (Vec<usize>, Vec<usize>) =
        (0..job.inputs.len()).partition(|&i| job.inputs[i].level == 0);
    let extents: Vec<KeyRange> = job.inputs.iter().map(|e| extent(job, e)).collect();
    run.sort_by(|&a, &b| extents[a].start.cmp(&extents[b].start));
    let mut out: Vec<Vec<usize>> = l0.into_iter().map(|i| vec![i]).collect();
    let first_run = out.len();
    for i in run {
        // The first chain whose last part ends at or before this one starts.
        let fits = out[first_run..].iter_mut().find(|c| {
            let last = *c.last().expect("a chain is never empty");
            extents[last]
                .end
                .as_ref()
                .is_some_and(|end| *end <= extents[i].start)
        });
        match fits {
            Some(c) => c.push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

/// Runs `job`: reads each input through its `Sections` (`sources[i]` for `job.inputs[i]`),
/// merges, filters at the horizon and writes outputs to `outs`. A database whose key is
/// revoked when the job starts is left out and pinned; one revoked during the run fails it as
/// [`Error::Revoked`], and the caller runs it again. `drops` are the set's manifest drops.
pub async fn run<S: Sections, Z: ZoneExtractor + Clone, O: Outputs>(
    job: &Job,
    drops: &[DropRange],
    sources: &[&S],
    keys: &dyn Keyring,
    zones: Z,
    opts: &Options,
    outs: &mut O,
) -> Result<Outcome<O::W>> {
    if sources.len() != job.inputs.len() {
        return Err(Error::Corrupt("one source per input"));
    }
    // Which databases each input contributes: not under a whole-database drop, key available.
    let mut revoked = BTreeSet::new();
    let mut metas: Vec<SstMeta> = Vec::with_capacity(job.inputs.len());
    for e in &job.inputs {
        let mut meta = e.meta.clone();
        let mut dbs = Vec::with_capacity(meta.dbs.len());
        for row in meta.dbs.drain(..) {
            if dropped_whole(drops, row.db_id) {
                continue;
            }
            if revoked.contains(&row.db_id) || !key_ok(keys, &e.meta, row.db_id, row.key_version)? {
                revoked.insert(row.db_id);
                continue;
            }
            dbs.push(row);
        }
        meta.dbs = dbs;
        metas.push(meta);
    }
    let drop_ranges: Vec<(KeyRange, u64)> = drops
        .iter()
        .map(|d| (d.range.bounds().intersect(&job.range), d.ts))
        .filter(|(r, _)| !r.is_empty())
        .collect();

    let mut inputs = Vec::with_capacity(job.inputs.len());
    let mut tombs = Vec::new();
    for chain in chains(job) {
        let mut parts = Vec::with_capacity(chain.len());
        for i in chain {
            let (e, meta) = (&job.inputs[i], &metas[i]);
            let clip = e.clip.bounds();
            let range = job.range.intersect(&clip);
            let mut sst = Sst::new(meta, keys);
            sst.clip = clip;
            parts.push(Input::plan(sst, sources[i], range, opts.window, opts.max_blocks).await?);
        }
        let input = Chain::open(parts).await?;
        tombs.extend(input.tombstones());
        inputs.push(input);
    }
    let mut filter = gc::Gc::new(job.horizon, job.bottom, gc::Tombs::new(tombs), drop_ranges);
    let kept: Vec<_> = filter
        .tombstones()
        .iter()
        .filter(|t| filter.keeps_tombstone(t))
        .cloned()
        .collect();
    let mut stats = Stats {
        tombstones: kept.len() as u64,
        ..Stats::default()
    };
    let mut writer = output::Writer::new(opts, zones, keys, outs, kept);
    let mut heap = Heap::new(&inputs, (0..inputs.len()).filter(|&i| inputs[i].live()));
    while let Some(i) = heap.top() {
        let e = inputs[i].entry();
        stats.read += 1;
        match filter.judge(&e) {
            gc::Verdict::Keep => writer.add(e)?,
            gc::Verdict::Duplicate => stats.duplicates += 1,
            gc::Verdict::Shadowed => stats.shadowed += 1,
            gc::Verdict::Delete => stats.deletes += 1,
            gc::Verdict::Dropped => stats.dropped += 1,
        }
        let live = inputs[i].advance().await?;
        heap.update_top(&inputs, live);
    }
    stats.written = writer.entries;
    stats.peak_input_bytes = inputs.iter().map(Chain::peak).sum();
    let (outputs, peak) = writer.close()?;
    stats.peak_writer_bytes = peak;
    let entries = outputs
        .iter()
        .map(|o| output_entry(job, o.meta.clone(), keys))
        .collect::<Result<Vec<_>>>()?;
    let revoked: Vec<u64> = revoked.into_iter().collect();
    let pins = job
        .inputs
        .iter()
        .flat_map(|e| revoked.iter().filter_map(|&db| e.pin(db)))
        .collect();
    Ok(Outcome {
        outputs,
        entries,
        pins,
        revoked,
        stats,
    })
}
