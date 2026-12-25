//! AC-480 to AC-482: files of L0 merge with files of their own size, so that a byte is written few times.

mod common;

use common::{Commit, Op, Store, TestKeys, key};
use pscale_fold::compact::{Options, Policy, plan};
use pscale_sst::manifest::{SstEntry, SstSet};

/// Files that all hold the same key: a run of `run` bytes, and L0 with one of each `(seq, bytes)`.
struct Files {
    one: SstEntry,
    set: SstSet,
    next: u128,
}

impl Files {
    fn new(run: u64) -> Self {
        let mut set = SstSet::default();
        let row: [Commit; 1] = [(1, Op::Put(key(1, 0, 0), vec![1; 10]))];
        Store::default().fold(&mut set, &row, 1, &TestKeys::new());
        let one = set.ssts.pop().unwrap();
        let mut files = Files { one, set, next: 1 };
        if run > 0 {
            files.add(1, 0, run);
        }
        files
    }

    fn add(&mut self, level: u8, seq: u64, bytes: u64) {
        let mut e = self.one.clone();
        (e.level, e.seq, e.meta.object_len) = (level, seq, bytes);
        e.id = self.next;
        self.next += 1;
        self.set.ssts.push(e);
    }

    fn l0(run: u64, l0: &[(u64, u64)]) -> Self {
        let mut files = Files::new(run);
        l0.iter().for_each(|&(seq, bytes)| files.add(0, seq, bytes));
        files
    }

    /// The level and the seqs of L0 that `policy` merges now.
    fn planned(&self, policy: &Policy) -> Option<(u8, Vec<u64>)> {
        let job = plan(&self.set, policy, 0)?;
        let l0 = job.inputs.iter().filter(|e| e.level == 0);
        Some((job.level, l0.map(|e| e.seq).collect()))
    }

    /// Folds `bytes` and merges until nothing is due. Returns the bytes written.
    fn fold(&mut self, seq: u64, bytes: u64, policy: &Policy) -> u64 {
        self.add(0, seq, bytes);
        let mut written = bytes;
        while let Some(job) = plan(&self.set, policy, 0) {
            let len = |level| {
                let of = job.inputs.iter().filter(|e| e.level == level);
                of.map(|e| e.meta.object_len).sum::<u64>()
            };
            // Updates of rows that the run has: it stays as large as it is.
            let out = if job.level == 0 { len(0) } else { len(1) };
            self.set.ssts.retain(|e| !job.inputs.contains(e));
            self.add(job.level, job.seq, out);
            written += out;
        }
        written
    }
}

const RUN: u64 = 256 << 20;

/// AC-480: a file many times larger than the newer ones is not written again with them, and with
/// `l0_alike_pct` at its most it is, as before.
#[test]
fn a_larger_file_is_left_out() {
    let mut l0 = vec![(2, 800)];
    l0.extend((3..11).map(|seq| (seq, 100)));
    let files = Files::l0(RUN, &l0);
    let policy = Policy::default();
    assert_eq!(files.planned(&policy), Some((0, (3..11).collect())));
    let any = Policy {
        l0_alike_pct: u64::MAX,
        ..policy
    };
    assert_eq!(files.planned(&any), Some((0, (2..11).collect())));
    // One small file fewer: only the old rule has enough.
    let files = Files::l0(RUN, &l0[..5]);
    assert_eq!(files.planned(&policy), None);
    assert_eq!(files.planned(&any), Some((0, (2..7).collect())));
}

/// AC-480: a file is alike up to `l0_alike_pct` of the average of the newer ones, whatever they are each.
#[test]
fn alike_is_measured_against_the_average() {
    let policy = Policy {
        l0_merge_files: 4,
        l0_alike_pct: 300,
        ..Policy::default()
    };
    let l0 = |oldest| Files::l0(RUN, &[(2, oldest), (3, 50), (4, 150), (5, 100)]);
    assert_eq!(l0(300).planned(&policy), Some((0, vec![2, 3, 4, 5])));
    assert_eq!(l0(301).planned(&policy), None);
    assert_eq!(l0(1).planned(&policy), Some((0, vec![2, 3, 4, 5])));
}

/// AC-480: the files of one fold merge or stay together, as they may hold the same rows.
#[test]
fn files_of_one_fold_stay_together() {
    let large = [(2, 1_000), (2, 1_000), (2, 1_000)];
    let alike = [(3, 100), (4, 100), (5, 50), (5, 50), (6, 100), (7, 100)];
    let files = Files::l0(RUN, &[&large[..], &alike].concat());
    let planned = files.planned(&Policy::default());
    assert_eq!(planned, Some((0, vec![3, 4, 5, 5, 6, 7])));
    // Two folds are enough if they have the files, but one is not merged with itself.
    let of = |folds: &[(u64, u64)]| Files::l0(RUN, &[&large[..], folds].concat());
    let two = of(&[(3, 100), (3, 100), (3, 100), (4, 100), (4, 100)]);
    assert_eq!(
        two.planned(&Policy::default()),
        Some((0, vec![3, 3, 3, 4, 4]))
    );
    assert_eq!(of(&[(3, 100); 5]).planned(&Policy::default()), None);
}

/// AC-480: files that are alike merge though a newer one is not like them, and keep their place below it.
#[test]
fn alike_files_below_a_small_one_merge() {
    let mut l0: Vec<_> = (2..10).map(|seq| (seq, 1_000)).collect();
    l0.push((10, 1));
    let files = Files::l0(RUN, &l0);
    assert_eq!(
        files.planned(&Policy::default()),
        Some((0, (2..10).collect()))
    );
    let job = plan(&files.set, &Policy::default(), 0).unwrap();
    assert_eq!(job.seq, 9);
    assert!(!job.bottom);
}

/// AC-481: more files than one job takes always start one, also when the last two count as one step.
#[test]
fn a_backlog_goes_to_the_run() {
    // Each four times as large as the next, so that no two are alike.
    let mut files = Files::new(1 << 50);
    (0..19).for_each(|i| files.add(0, 2 + i, 1 << (2 * (19 - i))));
    assert_eq!(files.planned(&Policy::default()), None);
    files.add(0, 21, 1);
    files.add(0, 21, 1);
    let (level, seqs) = files.planned(&Policy::default()).unwrap();
    assert_eq!((level, seqs), (1, (2..21).collect()));
}

/// Folds of about `fold` bytes until the run was merged some twenty times. Returns the bytes written for
/// each byte folded, and how many files L0 has after a fold, on average and at most.
fn folded(fold: u64, policy: &Policy) -> (f64, f64, usize) {
    let mut files = Files::new(RUN);
    let folds = 20 * RUN / 5 / fold;
    let (mut bytes, mut written, mut most, mut sum) = (0, 0, 0, 0);
    for i in 0..folds {
        // Half as large to half larger than `fold`, by turns that don't repeat soon.
        let one = fold / 2 + fold * (i * 7 % 11) / 10;
        bytes += one;
        written += files.fold(i + 2, one, policy);
        let l0 = files.set.ssts.len() - 1;
        (most, sum) = (most.max(l0), sum + l0);
    }
    let average = |n: u64, of: u64| n as f64 / of as f64;
    (average(written, bytes), average(sum as u64, folds), most)
}

/// AC-482, AC-483: with folds of 256 KiB to 32 MiB a byte is written at most ten times over a run that is updated evenly
/// (OQ-34), L0 stays under the files at which writers wait (NFR-O9), and point reads take at most a tenth
/// longer than under the rule before, which merged all of L0 at eight files or at a tenth of the run.
#[test]
fn a_byte_is_written_ten_times_at_most() {
    let policy = Policy::default();
    let before = Policy {
        l0_ratio_pct: 10,
        l0_merge_files: 8,
        l0_alike_pct: u64::MAX,
        ..policy
    };
    // A point read's nanoseconds, warm, by the files of L0: `view/get_warm_*`.
    let read = |files: f64| 880.0 + 160.0 * files;
    for shift in 18..=25 {
        let (times, files, most) = folded(1 << shift, &policy);
        let (old_times, old_files, _) = folded(1 << shift, &before);
        let slower = read(files) / read(old_files);
        let figures = format!(
            "{old_times:.1} -> {times:.1} times, {old_files:.1} -> {files:.1} files, {most} at most"
        );
        assert!(times <= 10.0, "{shift}: {figures}");
        assert!(most < policy.l0_files_max, "{shift}: {figures}");
        assert!(slower <= 1.1, "{shift}: {slower}, {figures}");
    }
}

/// AC-482: the same with files written for real: rows of a kilobyte, updated evenly in folds of a 256th of
/// the run. The run stays as large as it was.
#[test]
fn files_written_for_real_agree() {
    const ROWS: u32 = 4_096;
    let keys = TestKeys::new();
    let (mut store, mut set) = (Store::default(), SstSet::default());
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut ts = 0;
    let mut row = |k: u32| {
        ts += 1;
        let value = (0..125).flat_map(|_| random().to_le_bytes()).collect();
        (ts, Op::Put(key(1, 0, k), value))
    };
    let mut fold = |rows: &[Commit], seq, policy: &Policy| {
        store.fold(&mut set, rows, seq, &keys);
        let l0 = set.ssts.iter().filter(|e| e.seq == seq);
        let folded: u64 = l0.map(|e| e.meta.object_len).sum();
        let mut written = folded;
        while let Some(job) = plan(&set, policy, u64::MAX - 1) {
            let out = store.run(&job, &set, &keys, &Options::default()).unwrap();
            written += out.outputs.iter().map(|o| o.meta.object_len).sum::<u64>();
            out.edit(&job, &mut set).unwrap();
        }
        (folded, written)
    };
    let all: Vec<Commit> = (0..ROWS).map(&mut row).collect();
    let at_once = Policy {
        l0_merge_files: 1,
        ..Policy::default()
    };
    let (run, _) = fold(&all, 1, &at_once);
    let (mut folded, mut written) = (0, 0);
    // Three times into the run: each after some fifth of it.
    for seq in 0..160 {
        let some: Vec<Commit> = (0..16)
            .map(|i| row((seq as u32 * 1_237 + i * 251) % ROWS))
            .collect();
        let (one, all) = fold(&some, seq + 2, &Policy::default());
        (folded, written) = (folded + one, written + all);
    }
    let times = written as f64 / folded as f64;
    let figures = format!("{times:.1} times, {folded} folded over a run of {run}");
    assert!((5.0..10.0).contains(&times), "{figures}");
}
