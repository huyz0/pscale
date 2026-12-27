//! How a job hands its outputs over.

mod common;

use common::{Commit, Op, Store, TestKeys, key};
use pscale_fold::compact::{self, Options, Output, Policy, plan};
use pscale_sst::Uncached;
use pscale_sst::manifest::SstSet;
use pscale_sst::read::MemObject;
use pscale_sst::zone::NoZones;

/// Two versions of a thousand rows, over six databases, that don't compress.
fn history() -> Vec<Commit> {
    let row = |ts: u64| {
        let mut x = ts.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let next = |_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        };
        let value = (0..120).map(next).collect();
        (ts, Op::Put(key(ts / 400, 0, ts as u32 / 2), value))
    };
    (2..2_002).map(row).collect()
}

/// Every other commit in each of two files, so that both have every row.
fn two_l0(commits: &[Commit], keys: &TestKeys) -> (SstSet, Store) {
    let (mut set, mut store) = (SstSet::default(), Store::default());
    for i in 0..2 {
        let half: Vec<Commit> = commits.iter().skip(i).step_by(2).cloned().collect();
        store.fold(&mut set, &half, i as u64 + 1, keys);
    }
    (set, store)
}

fn policy() -> Policy {
    Policy {
        l0_merge_files: 2,
        ..Policy::default()
    }
}

/// The writer flushes each output's sink once it is finished, through the byte counter.
#[test]
fn each_output_sink_is_flushed() {
    let keys = TestKeys::new();
    let commits = history();
    let (set, store) = two_l0(&commits, &keys);
    let job = plan(&set, &policy(), 0).unwrap();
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

impl AsRef<[u8]> for Flagged {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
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
    let (set, store) = two_l0(&history(), &keys);
    let job = plan(&set, &policy(), 0).unwrap();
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
