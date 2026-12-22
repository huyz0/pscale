//! Reads whose files another leader replaced ([`Files::get`], [`Files::replace`]).

mod group;

use std::sync::Arc;

use bytes::Bytes;
use group::{BUCKET, Group, HOUR, eager, key, rows, ts};
use pscale_blob::{Op, Transport};
use pscale_bucket::store::sst_key;
use pscale_bucket::{ManifestError, View};
use pscale_fold::{Files, FoldError, Folder, Host, Logged, Replaced};
use pscale_sst::zone::NoZones;

/// The files leader 0 shows now, as node 1 reads them in a tenure that never checks them.
fn shown(g: &Group, files: &Files<NoZones>) -> Arc<View> {
    g.elect(0);
    let v = g.run(files.load(&g.tenure(0), &Logged::unheard()));
    v.unwrap().expect("a manifest")
}

/// Leader 0 writes `n` more rows and merges all there is; what was replaced is deleted.
fn merge(g: &Group, f: &mut Folder<NoZones>, from: u32) {
    for i in 0..2 {
        g.commit(0, &rows(from + i * 40, 40));
        g.maintain(0, f).unwrap();
    }
    g.advance(2 * HOUR);
    g.maintain(0, f).unwrap();
}

/// A group with files, and node 1's way to them.
fn written() -> (Group, Files<NoZones>) {
    let g = Group::new(eager());
    let files = g.files(1);
    g.elect(0);
    g.due(0, true);
    merge(&g, &mut g.folder(0), 0);
    (g, files)
}

/// Leader 0's next tenure merges again, below a snapshot open at `s`: the files known so far are
/// gone.
fn merged_again(g: &Group, from: u32, s: u64) {
    g.elect(0);
    g.due(0, true);
    g.nodes[0].hold(s);
    merge(g, &mut g.folder(0), from);
}

/// A scan whose replaced files are replaced too reads the newest in the place of those its leader
/// shows, and once the leader shows others, their replacement in the place of these only.
#[test]
fn files_replaced_twice_stand_in_for_those_shown() {
    let (g, files) = written();
    let (a, at, s) = (shown(&g, &files), ts(u64::MAX), g.now());
    let mut r = Replaced::default();
    let same = |x: &Arc<View>, y: &Arc<View>| Arc::ptr_eq(x, y);
    assert!(same(&r.current(a.clone()), &a));
    merged_again(&g, 100, s);
    let b = g.run(files.replace(&a, at, &mut r)).unwrap();
    merged_again(&g, 200, s);
    let c = g.run(files.replace(&b, at, &mut r)).unwrap();
    assert!(same(&r.current(a.clone()), &c));
    assert!(same(&r.current(b.clone()), &b));
    let d = shown(&g, &files);
    merged_again(&g, 300, s);
    let e = g.run(files.replace(&d, at, &mut r)).unwrap();
    assert!(same(&r.current(d), &e));
    assert!(same(&r.current(a.clone()), &a));
}

/// The manifest is read once for each leadership, and is one the log bears out.
#[test]
fn a_leadership_reads_its_manifest_once() {
    let (g, files) = written();
    assert_eq!(files.bucket(), BUCKET);
    let gets = |tenure| {
        let before = g.served(Op::Get);
        let known = g.nodes[0].work().known;
        g.run(files.load(tenure, &known)).unwrap().unwrap();
        g.served(Op::Get) - before
    };
    let first = g.tenure(0);
    assert_eq!([gets(&first), gets(&first)], [1, 0]);
    g.elect(0);
    let second = g.tenure(0);
    assert_eq!([gets(&second), gets(&second)], [1, 0]);
    let r = g.run(files.load(&first, &Logged::unheard()));
    assert!(matches!(r, Err(FoldError::Over)), "{r:?}");
}

/// Only files that are gone are looked for elsewhere: a damaged one is an error at once, and so
/// is a missing one that the current manifest still names.
#[test]
fn a_file_damaged_or_lost_is_an_error() {
    let (g, files) = written();
    let v = shown(&g, &files);
    let k = key(2, 0);
    for e in &v.manifest().set.ssts {
        let at = sst_key(BUCKET, e.id);
        let mut bytes = g.store.peek(&at).unwrap().to_vec();
        bytes.iter_mut().for_each(|b| *b ^= 1);
        g.store.poke(&at, Bytes::from(bytes));
    }
    let before = g.served(Op::Get);
    let r = g.run(files.get(&v, &k, ts(g.now())));
    assert!(matches!(r, Err(FoldError::Sst(_))), "{r:?}");
    assert_eq!(g.served(Op::Get) - before, 1);
    for key in g.objects() {
        g.run(g.store.delete(&key)).unwrap();
    }
    let r = g.run(files.get(&v, &k, ts(g.now())));
    let lost = FoldError::Manifest(ManifestError::Regressed);
    assert_eq!(format!("{r:?}"), format!("{:?}", Err::<(), _>(lost)));
}

/// A read at the oldest snapshot compactions keep goes on; one below it is refused.
#[test]
fn a_read_below_the_horizon_is_stale() {
    let (g, files) = written();
    let v = shown(&g, &files);
    let s = g.now();
    merged_again(&g, 100, s);
    let mut r = Replaced::default();
    let now = g.run(files.replace(&v, ts(u64::MAX), &mut r)).unwrap();
    assert_eq!(now.manifest().gc_horizon, s);
    g.run(files.replace(&v, ts(s), &mut r)).unwrap();
    let below = g.run(files.replace(&v, ts(s - 1), &mut r));
    assert!(matches!(below, Err(FoldError::Stale)), "{below:?}");
}

/// A scan whose memory was taken with older files reads no higher than those: compactions since
/// may have dropped what it sees there, however new its snapshot.
#[test]
fn files_older_than_the_horizon_have_no_replacement_whatever_the_snapshot() {
    let (g, files) = written();
    let v = shown(&g, &files);
    g.commit(0, &rows(90, 1));
    merged_again(&g, 100, g.now());
    assert!(v.manifest().folded_through < g.now());
    let r = g.run(files.replace(&v, ts(u64::MAX), &mut Replaced::default()));
    assert!(matches!(r, Err(FoldError::Stale)), "{r:?}");
}
