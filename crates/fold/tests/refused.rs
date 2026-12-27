//! What a leader does about files that do not pass their check (AC-834 to AC-837).

mod group;
#[path = "../../sst/tests/common/faulty.rs"]
mod memory;

use group::{Group, HOUR, eager, key, rows};
use memory::Faulty;
use pscale_blob::{Op, Timer};
use pscale_bucket::manifest::{Refused, Work};
use pscale_clock::Timestamp;
use pscale_fold::{FoldError, Folder, Settings};
use pscale_sst::Error;
use pscale_sst::codec::Codec;
use pscale_sst::crypt::SectionKind;
use pscale_sst::zone::NoZones;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

/// What fails on a node, until it is told otherwise: the blocks compressed with a codec, and all indexes.
#[derive(Default)]
struct Broken {
    codec: AtomicU8,
    indexes: AtomicBool,
}

const NEW: u8 = Codec::Lz4 as u8;
const MERGED: u8 = Codec::Zstd as u8;

impl Broken {
    fn codec(&self, codec: u8) {
        self.codec.store(codec, Relaxed);
    }
}

/// A group whose nodes `faulty` write files wrong, and what of them.
fn group(settings: Settings, faulty: &[usize]) -> (Group, Arc<Broken>) {
    let (mut g, broken) = (Group::new(settings), Arc::<Broken>::default());
    for &n in faulty {
        let what = Arc::clone(&broken);
        let flip = move |m: &memory::Moment<'_>| {
            // A block's codec comes before the length of its table.
            let codec = m.plain[m.plain.len().saturating_sub(5)];
            let codec = codec != 0 && codec == what.codec.load(Relaxed);
            let index = what.indexes.load(Relaxed) && m.kind == SectionKind::Index;
            (!m.opened && (m.kind == SectionKind::Block && codec || index)).then_some(9)
        };
        g.keyring(n, Arc::new(Faulty::new(g.keys.clone(), flip)));
    }
    (g, broken)
}

/// One round that must end with a file refused, in a row the `times`th on its node.
fn refused(g: &Group, n: usize, f: &mut Folder<NoZones>, work: Work, times: u32) {
    match g.maintain(n, f) {
        Err(FoldError::Refused {
            work: w,
            times: t,
            why: Error::Unsound(_),
        }) => assert_eq!((w, t), (work, times)),
        r => panic!("{r:?}"),
    }
    g.assert_whole(f);
    g.assert_reads(n, g.now());
}

fn notes(f: &Folder<NoZones>) -> Vec<(Work, u64, u32)> {
    let all = f.manifest().map_or(&[][..], |m| &m.refused);
    let note = |r: &Refused| (r.work, r.node, r.times);
    all.iter().map(note).collect()
}

/// Commits, and folds them, so that the next round merges.
fn two_files(g: &Group, n: usize, f: &mut Folder<NoZones>) {
    g.due(n, true);
    g.commit(n, &rows(0, 60));
    g.maintain(n, f).unwrap();
    g.commit(n, &rows(20, 60));
}

/// The objects of tries that came to nothing go as those that were replaced do.
fn assert_nothing_left(g: &Group, n: usize, f: &mut Folder<NoZones>) {
    for _ in 0..3 {
        g.advance(2 * HOUR);
        g.maintain(n, f).unwrap();
    }
    let named = f.manifest().unwrap().set.ssts.len();
    assert_eq!(g.objects().len(), named, "objects left");
}

/// AC-834, AC-835: a merge that writes files wrong replaces nothing. The third time in a row the node asks for
/// another leader, which knows of it, merges well and forgets it.
#[test]
fn a_node_whose_merges_are_refused_gives_way() {
    let (g, broken) = group(eager(), &[0]);
    g.elect(0);
    let mut f = g.folder(0);
    broken.codec(MERGED);
    two_files(&g, 0, &mut f);
    for (times, wait) in [(1, 10), (2, 20), (3, 40)] {
        refused(&g, 0, &mut f, Work::Merge, times);
        assert_eq!(notes(&f), [(Work::Merge, 0, times)]);
        assert_eq!(f.manifest().unwrap().set.ssts.len(), 2, "both inputs stay");
        assert_eq!(f.new_files(), 2);
        // Not at once again, and no request till then.
        g.advance(Duration::from_secs(wait - 1));
        let requests = g.requests();
        assert!(g.maintain(0, &mut f).unwrap().is_some());
        assert_eq!(g.requests(), requests);
        g.advance(Duration::from_secs(1));
    }
    assert_eq!(g.nodes[0].gave_way(), 1);
    g.elect(1);
    let mut f = g.folder(1);
    g.maintain(1, &mut f).unwrap();
    assert_eq!(notes(&f), []);
    assert_eq!(
        f.manifest()
            .unwrap()
            .set
            .ssts
            .iter()
            .filter(|e| e.level == 0)
            .count(),
        0
    );
    assert_eq!(g.nodes[1].gave_way(), 0);
    g.assert_reads(1, g.now());
    assert_nothing_left(&g, 1, &mut f);
}

/// AC-834: a fold that is written wrong is not sent. Its rows stay in memory, and another leader writes them.
#[test]
fn a_node_whose_folds_are_refused_gives_way() {
    let (g, broken) = group(eager(), &[0]);
    g.elect(0);
    let mut f = g.folder(0);
    g.due(0, true);
    broken.codec(NEW);
    g.commit(0, &rows(0, 60));
    for times in 1..=3 {
        refused(&g, 0, &mut f, Work::Fold, times);
        assert_eq!(notes(&f), [(Work::Fold, 0, times)]);
        assert_eq!(g.nodes[0].frozen(), 1);
        assert_eq!(g.objects(), []);
        assert_eq!(g.served(Op::Put), u64::from(times), "the manifest alone");
    }
    assert_eq!(g.nodes[0].gave_way(), 1);
    // One that is well writes the same part under its own name.
    g.elect(1);
    let mut f = g.folder(1);
    g.maintain(1, &mut f).unwrap();
    assert_eq!((notes(&f), g.nodes[1].frozen()), (vec![], 0));
    g.assert_reads(1, g.now());
    assert_nothing_left(&g, 1, &mut f);
}

/// AC-834: once it is well again the node goes on by itself, with the freeze it has.
#[test]
fn a_fold_that_was_refused_once_is_built_again() {
    let (g, broken) = group(eager(), &[0]);
    g.elect(0);
    let mut f = g.folder(0);
    g.due(0, true);
    broken.codec(NEW);
    g.commit(0, &rows(0, 60));
    refused(&g, 0, &mut f, Work::Fold, 1);
    broken.codec(0);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(
        (notes(&f), g.nodes[0].frozen(), g.nodes[0].gave_way()),
        (vec![], 0, 0)
    );
    g.assert_reads(0, g.now());
    assert_nothing_left(&g, 0, &mut f);
}

/// AC-836: where the next leader's merges are refused too, the fault goes with the merge. It keeps the lead,
/// nobody waits for that merge, and it is written without what may be at fault.
#[test]
fn a_merge_that_no_node_gets_right_takes_no_other_node() {
    let mut settings = eager();
    settings.policy.l0_files_max = 2;
    let (g, broken) = group(settings, &[0, 1]);
    g.elect(0);
    let mut f = g.folder(0);
    broken.codec(MERGED);
    two_files(&g, 0, &mut f);
    for times in 1..=3 {
        refused(&g, 0, &mut f, Work::Merge, times);
        g.advance(HOUR);
    }
    g.elect(1);
    let mut f = g.folder(1);
    refused(&g, 1, &mut f, Work::Merge, 1);
    assert_eq!(notes(&f), [(Work::Merge, 0, 3), (Work::Merge, 1, 1)]);
    assert_eq!((g.nodes[1].gave_way(), f.new_files()), (0, 0));
    // Who leads next and knows that it fails has not failed yet: commits wait for its try.
    g.elect(0);
    let mut again = g.folder(0);
    g.run(again.load(0)).unwrap();
    assert_eq!(again.new_files(), 2);
    g.elect(1);
    let mut f = g.folder(1);
    refused(&g, 1, &mut f, Work::Merge, 2);
    // Without a codec it is well. That says nothing of the fault, which the manifest still tells of.
    let known = notes(&f);
    g.advance(HOUR);
    g.maintain(1, &mut f).unwrap();
    assert_eq!((notes(&f), f.new_files()), (known, 0));
    // So the next merges are written so at once. After six hours one is as ever again.
    for hours in 2..=6 {
        two_files(&g, 1, &mut f);
        g.maintain(1, &mut f).unwrap();
        assert_eq!(notes(&f).len(), 2, "{hours}");
        g.advance(HOUR);
    }
    g.commit(1, &rows(0, 60));
    refused(&g, 1, &mut f, Work::Merge, 3);
    g.advance(HOUR);
    g.maintain(1, &mut f).unwrap();
    // Any other node knows: it tries once, and asks nobody.
    g.elect(2);
    let mut f = g.folder(2);
    broken.codec(0);
    g.advance(7 * HOUR);
    two_files(&g, 2, &mut f);
    g.maintain(2, &mut f).unwrap();
    assert_eq!(notes(&f), [], "one written as ever has passed");
    let asked: Vec<_> = g.nodes.iter().map(|n| n.gave_way()).collect();
    assert_eq!(asked, [1, 0, 0]);
    let (n, mut f) = (2, f);
    g.assert_reads(n, g.now());
    assert_nothing_left(&g, n, &mut f);
}

/// AC-836: folds that fail on every node: the lead moves once, and each later one is written plain at once.
#[test]
fn folds_that_no_node_gets_right_take_no_other_node() {
    let (g, broken) = group(eager(), &[0, 1, 2]);
    broken.codec(NEW);
    g.elect(0);
    let mut f = g.folder(0);
    g.due(0, true);
    g.commit(0, &rows(0, 60));
    for times in 1..=3 {
        refused(&g, 0, &mut f, Work::Fold, times);
    }
    // What is noted once a second node failed stays as it is.
    for (n, times) in [(1, 1), (2, 1), (0, 3), (1, 1)] {
        g.elect(n);
        let mut f = g.folder(n);
        g.due(n, true);
        g.commit(n, &rows(0, 60));
        refused(&g, n, &mut f, Work::Fold, times);
        // It is noted, and a second time in this state would be no news.
        broken.indexes.store(true, Relaxed);
        let puts = g.served(Op::Put);
        refused(&g, n, &mut f, Work::Fold, times);
        assert_eq!(g.served(Op::Put), puts);
        broken.indexes.store(false, Relaxed);
        for from in [0, 10, 20] {
            g.maintain(n, &mut f).unwrap();
            assert_eq!(g.nodes[n].frozen(), 0);
            g.commit(n, &rows(from, 60));
        }
        g.maintain(n, &mut f).unwrap();
        assert!(!notes(&f).is_empty());
        g.assert_reads(n, g.now());
    }
    let asked: Vec<_> = g.nodes.iter().map(|n| n.gave_way()).collect();
    assert_eq!(asked, [1, 0, 0]);
}

/// AC-836: a merge without a codec writes many times what it reads where rows compress well, and may.
#[test]
fn a_plain_merge_of_rows_that_compress_ends() {
    let mut settings = eager();
    settings.flush.block_size = 32 << 10;
    settings.compact.writer.block_size = 32 << 10;
    settings.compact.target_bytes = 4 << 10;
    settings.compact.max_bytes = 16 << 10;
    let (g, broken) = group(settings, &[0, 1]);
    let row = |i: u32| (key(u64::from(i / 50) + 2, i % 50), Some(vec![7; 1_000]));
    let all: Vec<_> = (0..1_000).map(row).collect();
    broken.codec(MERGED);
    for n in [0, 1] {
        g.elect(n);
        let mut f = g.folder(n);
        g.due(n, true);
        if n == 0 {
            g.commit(n, &all);
            g.maintain(n, &mut f).unwrap();
            g.commit(n, &all);
        }
        refused(&g, n, &mut f, Work::Merge, 1);
        if n == 1 {
            g.advance(HOUR);
            let read: u64 = f
                .manifest()
                .unwrap()
                .set
                .ssts
                .iter()
                .map(|e| e.meta.object_len)
                .sum();
            g.maintain(n, &mut f).unwrap();
            let set = &f.manifest().unwrap().set;
            assert!(set.ssts.iter().all(|e| e.level > 0), "it was merged");
            let wrote: u64 = set.ssts.iter().map(|e| e.meta.object_len).sum();
            assert!(wrote > 10 * read, "{wrote} of {read}");
            g.assert_reads(n, g.now());
        }
    }
}

/// AC-836: a node that nobody relieves goes on alone: it asks three times, then no more, and tries ever later, up
/// to an hour, though as many files wait as may.
#[test]
fn a_node_that_nobody_relieves_goes_on() {
    let mut settings = eager();
    settings.policy.l0_files_max = 2;
    let (g, broken) = group(settings, &[0]);
    g.elect(0);
    let mut f = g.folder(0);
    two_files(&g, 0, &mut f);
    broken.codec(MERGED);
    let mut waits = Vec::new();
    for times in 1..=12 {
        // From here on it is not the codec alone.
        broken.indexes.store(times >= 6, Relaxed);
        refused(&g, 0, &mut f, Work::Merge, times);
        assert_eq!(f.new_files(), if times < 6 { 2 } else { 0 });
        let now = Timestamp::from_parts(g.time.now().as_nanos() / 1000, 0);
        let wait = f.retry(None, now).unwrap().micros() - now.micros();
        waits.push(wait.div_ceil(1_000_000));
        g.advance(Duration::from_micros(wait));
    }
    assert_eq!(
        waits,
        [10, 20, 40, 60, 60, 320, 640, 1280, 2560, 3600, 3600, 3600]
    );
    assert_eq!(g.nodes[0].gave_way(), 3);
    broken.indexes.store(false, Relaxed);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(notes(&f), [(Work::Merge, 0, 12)], "without a codec");
    broken.codec(0);
    g.advance(7 * HOUR);
    two_files(&g, 0, &mut f);
    g.maintain(0, &mut f).unwrap();
    assert_eq!(notes(&f), []);
    g.assert_reads(0, g.now());
}

/// AC-837: with the check off a file goes as it was written.
#[test]
fn nothing_is_read_again_if_it_is_not_to_be() {
    let mut settings = eager();
    settings.read_back = false;
    settings.compact.read_back = false;
    let (g, broken) = group(settings, &[0]);
    g.elect(0);
    let mut f = g.folder(0);
    g.due(0, true);
    broken.indexes.store(true, Relaxed);
    g.commit(0, &rows(0, 60));
    g.maintain(0, &mut f).unwrap();
    assert_eq!(f.manifest().unwrap().set.ssts.len(), 1);
}
