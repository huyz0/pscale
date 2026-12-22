//! AC-105, AC-106, AC-109, AC-110, AC-111: what one job writes, leaves out, holds and reads.

mod common;

use bytes::Bytes;
use common::{Commit, Op, Store, TestKeys, key, model, table_range};
use pscale_fold::compact::{self, Job, Options, Output, Policy, plan};
use pscale_sst::codec::Codec;
use pscale_sst::entry::KeyRange;
use pscale_sst::manifest::SstSet;
use pscale_sst::merge::{Version, block_versions};
use pscale_sst::read::{Counting, MemObject, RangeRead};
use pscale_sst::scan::{Scan, ScanSpec};
use pscale_sst::zone::NoZones;
use pscale_sst::{Keyring, Sst, SstMeta, Uncached};

/// Every version one SST holds.
fn versions(meta: &SstMeta, bytes: &Bytes, keys: &dyn Keyring) -> Vec<Version> {
    let sst = Sst::new(meta, keys);
    let src = Uncached(MemObject(bytes.clone()));
    let spec = ScanSpec::new(KeyRange::all(), u64::MAX);
    let mut scan = pollster::block_on(Scan::plan(&sst, &src, &spec)).unwrap();
    let mut out = Vec::new();
    while let Some(blocks) = pollster::block_on(scan.next_round(&sst, &src)).unwrap() {
        for b in &blocks {
            block_versions(b, &mut out).unwrap();
        }
    }
    out
}

/// Databases 1..=5 of `rows` rows each (two versions of each), and a sixth of `big` rows.
fn history(rows: u32, big: u32) -> Vec<Commit> {
    let mut c = Vec::new();
    let mut ts: u64 = 0;
    for db in 1..=6u64 {
        let n = if db == 6 { big } else { rows };
        for k in 0..n {
            for _ in 0..2u8 {
                ts += 1;
                let mut x = ts.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                let value = (0..120)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        x as u8
                    })
                    .collect();
                c.push((ts, Op::Put(key(db, 0, k), value)));
            }
        }
    }
    c
}

fn two_l0(commits: &[Commit], keys: &TestKeys) -> (SstSet, Store) {
    let mut set = SstSet::default();
    let mut store = Store::default();
    // Alternate commits, so every database is in both.
    let half = |r: usize| -> Vec<Commit> { commits.iter().skip(r).step_by(2).cloned().collect() };
    store.fold(&mut set, &half(0), 1, keys);
    store.fold(&mut set, &half(1), 2, keys);
    (set, store)
}

fn merge2() -> Policy {
    Policy {
        l0_merge_files: 2,
        ..Policy::default()
    }
}

/// AC-105: outputs close at the first database boundary past the target; a database over the
/// maximum is cut between keys, never between two versions of one key; data blocks are zstd.
#[test]
fn outputs_are_cut_between_databases_and_big_ones_between_keys() {
    let keys = TestKeys::new();
    let commits = history(60, 900);
    let (set, mut store) = two_l0(&commits, &keys);
    let opts = Options {
        target_bytes: 8 << 10,
        max_bytes: 40 << 10,
        ..Options::default()
    };
    // Horizon 0 keeps both versions of every row, so a key's versions could straddle a cut.
    let job = plan(&set, &merge2(), 0).unwrap();
    let out = store.run(&job, &set, &keys, &opts).unwrap();
    let mut last: Option<Vec<u8>> = None;
    let mut seen_dbs = Vec::new();
    for o in &out.outputs {
        assert_eq!(o.meta.codec, Codec::Zstd);
        let dbs: Vec<u64> = o.meta.dbs.iter().map(|r| r.db_id).collect();
        let vs = versions(&o.meta, &Bytes::from(o.sink.clone()), &keys);
        if let Some(prev) = &last {
            assert_ne!(prev, &vs[0].key, "two versions of one key across a cut");
        }
        last = Some(vs.last().unwrap().key.clone());
        seen_dbs.push(dbs);
    }
    // Small databases never span two outputs; the big one does.
    for db in 1..=5u64 {
        let n = seen_dbs.iter().filter(|d| d.contains(&db)).count();
        assert_eq!(n, 1, "database {db} spans {n} outputs: {seen_dbs:?}");
    }
    assert!(seen_dbs.iter().filter(|d| d.contains(&6)).count() > 1);
    // An output past the target closed at the next database: none holds more than one
    // database beyond the one that crossed it.
    for (o, dbs) in out.outputs.iter().zip(&seen_dbs) {
        if dbs.len() > 1 {
            assert!(o.meta.object_len < (40 << 10) + (16 << 10));
        }
    }
    // With a target above two small databases, they share an output: the cut waits for one.
    let wide = Options {
        target_bytes: 40 << 10,
        max_bytes: 80 << 10,
        ..Options::default()
    };
    let shared = store.run(&job, &set, &keys, &wide).unwrap();
    assert!(
        shared.outputs[0].meta.dbs.len() >= 2,
        "databases 1 and 2 share the first output"
    );
    let mut set = set;
    out.edit(&job, &mut set).unwrap();
    let n = commits.len() as u64;
    assert_eq!(store.read(&set, &keys, n), model(&commits, &[], n));
    assert_eq!(store.read(&set, &keys, n / 3), model(&commits, &[], n / 3));
}

/// AC-106: a revoked database is left out and pinned, and reads as before once its key is
/// back; a whole-database drop is left out without its key; a table drop's rows go.
#[test]
fn revoked_databases_are_pinned_and_dropped_ones_left_out() {
    let keys = TestKeys::new();
    let mut commits = history(30, 30);
    let n = commits.len() as u64;
    commits.push((n + 1, Op::Put(key(2, 1, 7), vec![9; 10])));
    let (mut set, mut store) = two_l0(&commits, &keys);
    let whole = KeyRange::new(&3u64.to_be_bytes(), &4u64.to_be_bytes());
    set.add_drop(&whole, n + 5, &keys).unwrap();
    set.add_drop(&table_range(2, 0), n + 5, &keys).unwrap();
    let drops = [(whole.clone(), n + 5), (table_range(2, 0), n + 5)];
    keys.revoke(3); // dropped: needs no key
    keys.revoke(4); // revoked: pinned
    let job = plan(&set, &merge2(), n + 2).unwrap();
    let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
    assert_eq!(out.revoked, vec![4]);
    assert_eq!(out.pins.len(), 2, "both inputs held database 4");
    for o in &out.outputs {
        assert!(o.meta.dbs.iter().all(|r| r.db_id != 3 && r.db_id != 4));
    }
    assert_eq!(
        out.stats.dropped, 60,
        "table 0 of database 2, both versions"
    );
    out.edit(&job, &mut set).unwrap();
    keys.grant(3);
    keys.grant(4);
    let s = n + 6;
    assert_eq!(store.read(&set, &keys, s), model(&commits, &drops, s));
    let db4 = store
        .read(&set, &keys, s)
        .into_keys()
        .filter(|k| k[..8] == 4u64.to_be_bytes())
        .count();
    assert_eq!(db4, 30, "database 4's rows read through its pins");
}

/// AC-109, AC-110: an input holds at most `window × max_blocks` decoded blocks, every input
/// byte is read at most once, and nothing is listed.
#[test]
fn inputs_are_read_once_in_bounded_rounds() {
    let keys = TestKeys::new();
    let commits = history(200, 2000);
    let (set, store) = two_l0(&commits, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let srcs: Vec<Uncached<Recording<Counting<MemObject>>>> = job
        .inputs
        .iter()
        .map(|e| {
            Uncached(Recording::new(
                Counting::new(MemObject(store.objects[&e.id].clone())),
                e.meta.object_len,
            ))
        })
        .collect();
    let refs: Vec<&Uncached<Recording<Counting<MemObject>>>> = srcs.iter().collect();
    let opts = Options {
        max_blocks: 4,
        ..Options::default()
    };
    let mut outs = Store::default();
    let out = pollster::block_on(compact::run(
        &job, &set.drops, &refs, &keys, NoZones, &opts, &mut outs,
    ))
    .unwrap();
    // 512-byte blocks in these inputs (Store::fold): four per read, one read per input.
    assert!(
        out.stats.peak_input_bytes <= 2 * 4 * 600,
        "{} bytes of input blocks held",
        out.stats.peak_input_bytes
    );
    for (e, s) in job.inputs.iter().zip(&srcs) {
        let c = s.0.inner.counts();
        assert!(c.rounds > 1, "many rounds");
        assert!(
            c.bytes <= e.meta.object_len,
            "{} bytes read of a {} byte object",
            c.bytes,
            e.meta.object_len
        );
        // No byte is read twice: the ranges asked for are pairwise disjoint.
        let mut ranges = s.0.ranges();
        ranges.sort_unstable();
        for w in ranges.windows(2) {
            assert!(
                w[0].0 + u64::from(w[0].1) <= w[1].0,
                "{:?} overlaps {:?}",
                w[0],
                w[1]
            );
        }
        assert_eq!(ranges.len() as u64, c.ranges);
    }
    // And it is counted: two inputs of four blocks of at least half their 512-byte target.
    assert!(out.stats.peak_input_bytes >= 2 * 4 * 256);
    // The writer holds at least its open block and its zstd context.
    assert!(out.stats.peak_writer_bytes >= 64 << 10);
}

/// AC-109: values that compress to nothing count for what they decode to.
#[test]
fn inputs_of_large_values_are_bounded_too() {
    let keys = TestKeys::new();
    let (mut set, mut store) = (SstSet::default(), Store::default());
    store.block_size = 32 << 10;
    for f in 0..2u32 {
        let put = |k: u32| {
            let v = vec![f as u8; 1 << 20];
            (u64::from(f + 1), Op::Put(key(1, 1, k * 2 + f), v))
        };
        let commits: Vec<Commit> = (0..12).map(put).collect();
        store.fold(&mut set, &commits, u64::from(f + 1), &keys);
    }
    let job = plan(&set, &merge2(), 0).unwrap();
    let opts = Options::default();
    let out = store.run(&job, &set, &keys, &opts).unwrap();
    let each = (opts.window * opts.max_blocks * (32 << 10)) as u64;
    assert!(
        out.stats.peak_input_bytes as u64 <= 2 * each,
        "{} bytes of input blocks held",
        out.stats.peak_input_bytes
    );
    out.edit(&job, &mut set).unwrap();
    assert_eq!(store.read(&set, &keys, 9).len(), 24);
}

/// AC-109: a run of many SSTs is read as one stream, so a job over two L0 SSTs and the whole
/// run holds three inputs' blocks at most, and the result equals the model.
#[test]
fn a_long_run_is_read_as_one_input() {
    let keys = TestKeys::new();
    let commits = history(200, 2000);
    let (base, top) = commits.split_at(commits.len() / 2);
    let mut set = SstSet::default();
    let mut store = Store::default();
    store.fold(&mut set, base, 1, &keys);
    let into_run = Policy {
        l0_merge_files: 1,
        ..Policy::default()
    };
    let small = Options {
        target_bytes: 8 << 10,
        writer: pscale_sst::WriterOptions {
            block_size: 512,
            ..Options::default().writer
        },
        ..Options::default()
    };
    let job = plan(&set, &into_run, 0).unwrap();
    store
        .run(&job, &set, &keys, &small)
        .unwrap()
        .edit(&job, &mut set)
        .unwrap();
    let run = set.ssts.iter().filter(|e| e.level > 0).count();
    assert!(run >= 6, "{run} run SSTs");
    let half = |r: usize| -> Vec<Commit> { top.iter().skip(r).step_by(2).cloned().collect() };
    store.fold(&mut set, &half(0), 2, &keys);
    store.fold(&mut set, &half(1), 3, &keys);
    let all = Policy {
        l0_ratio_pct: 0,
        ..into_run
    };
    let job = plan(&set, &all, 0).unwrap();
    assert_eq!(job.inputs.len(), 2 + run);
    let opts = Options {
        max_blocks: 4,
        ..Options::default()
    };
    let out = store.run(&job, &set, &keys, &opts).unwrap();
    // 512-byte blocks in L0 (Store::fold) and in the run: four per read, three inputs at a time.
    assert!(
        out.stats.peak_input_bytes <= 3 * 4 * 600,
        "{} bytes of input blocks held over {} inputs",
        out.stats.peak_input_bytes,
        job.inputs.len()
    );
    out.edit(&job, &mut set).unwrap();
    for s in [0, commits.len() as u64] {
        assert_eq!(
            store.read(&set, &keys, s),
            model(&commits, &[], s),
            "snapshot {s}"
        );
    }
}

/// AC-111: the same job, inputs, options and output ids give the same plaintext digests.
#[test]
fn the_same_job_gives_the_same_digests() {
    let commits = history(40, 300);
    let digests = |seed: u64| {
        let keys = TestKeys::with_seed(seed);
        let (set, mut store) = two_l0(&commits, &keys);
        let job: Job = plan(&set, &merge2(), 50).unwrap();
        store.next_id = 100;
        let opts = Options {
            target_bytes: 8 << 10,
            ..Options::default()
        };
        let out = store.run(&job, &set, &keys, &opts).unwrap();
        assert!(out.outputs.len() > 1);
        out.outputs.iter().map(|o| o.digest).collect::<Vec<_>>()
    };
    assert_eq!(
        digests(1),
        digests(2),
        "sealed bytes differ, plaintext does not"
    );
    let mut each = digests(1);
    let outputs = each.len();
    each.sort_unstable();
    each.dedup();
    assert_eq!(each.len(), outputs, "other rows, another digest");
}

/// The writer flushes each output's sink once it is finished, through the byte counter.
#[test]
fn each_output_sink_is_flushed() {
    let keys = TestKeys::new();
    let commits = history(40, 300);
    let (set, store) = two_l0(&commits, &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let srcs: Vec<Uncached<MemObject>> = job
        .inputs
        .iter()
        .map(|e| Uncached(MemObject(store.objects[&e.id].clone())))
        .collect();
    let refs: Vec<&Uncached<MemObject>> = srcs.iter().collect();
    let opts = Options {
        target_bytes: 8 << 10,
        ..Options::default()
    };
    let mut outs = Flushing(0);
    let out = pollster::block_on(compact::run(
        &job, &set.drops, &refs, &keys, NoZones, &opts, &mut outs,
    ))
    .unwrap();
    assert!(out.outputs.len() > 1);
    for o in &out.outputs {
        assert!(o.sink.flushed, "output {:x} not flushed", o.meta.sst_id);
    }
}

/// Output sinks that note whether they were flushed.
struct Flushing(u128);

struct Flagged {
    bytes: Vec<u8>,
    flushed: bool,
}

impl std::io::Write for Flagged {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.flushed = false;
        self.bytes.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushed = true;
        Ok(())
    }
}

impl compact::Outputs for Flushing {
    type W = Flagged;
    fn next(&mut self) -> pscale_sst::Result<(u128, Flagged)> {
        self.0 += 1;
        Ok((
            self.0,
            Flagged {
                bytes: Vec::new(),
                flushed: false,
            },
        ))
    }
}

/// An output is handed over before the next grows, so no more than one waits in memory.
#[test]
fn an_output_is_handed_over_before_the_next_grows() {
    let keys = TestKeys::new();
    let (set, store) = two_l0(&history(40, 300), &keys);
    let job = plan(&set, &merge2(), 0).unwrap();
    let srcs = store.sources(&job);
    let opts = Options {
        target_bytes: 8 << 10,
        ..Options::default()
    };
    let mut outs = InTurn::default();
    let done = pollster::block_on(compact::run(
        &job,
        &set.drops,
        &srcs.iter().collect::<Vec<_>>(),
        &keys,
        NoZones,
        &opts,
        &mut outs,
    ));
    let n = done.unwrap().outputs.len();
    assert!(n > 2);
    assert_eq!((outs.begun, outs.stored), (n, n));
}

#[derive(Default)]
struct InTurn {
    begun: usize,
    stored: usize,
}

impl compact::Outputs for InTurn {
    type W = Vec<u8>;
    fn next(&mut self) -> pscale_sst::Result<(u128, Vec<u8>)> {
        assert!(self.begun <= self.stored + 1, "two wait");
        self.begun += 1;
        Ok((self.begun as u128, Vec::new()))
    }
    async fn store(&mut self, out: Output<Vec<u8>>) -> pscale_sst::Result<Output<Vec<u8>>> {
        self.stored += 1;
        Ok(out)
    }
}

/// Records every range read through it, to show none is read twice.
struct Recording<R> {
    inner: R,
    len: u64,
    seen: std::sync::Mutex<Vec<(u64, u32)>>,
}

impl<R> Recording<R> {
    fn new(inner: R, len: u64) -> Self {
        Recording {
            inner,
            len,
            seen: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn ranges(&self) -> Vec<(u64, u32)> {
        self.seen.lock().unwrap().clone()
    }

    fn note(&self, r: &[(u64, u32)]) {
        self.seen.lock().unwrap().extend_from_slice(r);
    }
}

impl<R: RangeRead + Send> RangeRead for Recording<R> {
    type Error = R::Error;

    async fn read_range(&self, offset: u64, len: u32) -> Result<Bytes, R::Error> {
        self.note(&[(offset, len)]);
        self.inner.read_range(offset, len).await
    }

    async fn read_suffix(&self, len: u32) -> Result<Bytes, R::Error> {
        let n = self.len.min(u64::from(len));
        self.note(&[(self.len - n, n as u32)]);
        self.inner.read_suffix(len).await
    }

    async fn read_ranges(&self, ranges: &[(u64, u32)]) -> Result<Vec<Bytes>, R::Error> {
        self.note(ranges);
        self.inner.read_ranges(ranges).await
    }
}
