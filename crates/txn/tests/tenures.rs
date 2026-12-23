//! What a leader's files rest on: its tenure ends with its term, and only the tenure that leads
//! shows files or logs records of them.

mod three;

use pscale_clock::Timestamp;
use pscale_fold::{Installed, Record, Tenure};
use pscale_txn::{Layout, Memory};
use three::*;

/// The database of every key.
const DB: u64 = 10;

const BUCKET: u64 = 3;

/// Three nodes whose rows are in files, and the one that leads them.
fn stored() -> (Three, usize) {
    stored_by(&Membership::new([1, 2, 3]))
}

fn stored_by(members: &Membership) -> (Three, usize) {
    let mut t = Three::with(Settings::default().window_bytes, members);
    for r in &mut t.reps {
        *r = Replica::with_files(pscale_txn::Settings::default(), G, &Layout::one(BUCKET));
    }
    let a = t.serving(&[0, 1, 2]);
    (t, a)
}

#[test]
fn a_tenure_ends_with_the_first_entry_of_a_later_term() {
    let (mut t, a) = stored();
    let r = &mut t.reps[a];
    let tenure = r.tenure().unwrap().clone();
    let term = tenure.fence().term;
    r.entry(G, term, 90);
    r.entry(G + 1, term + 1, 91);
    assert!(!tenure.is_over() && r.tenure().is_some());
    r.entry(G, term + 1, 92);
    assert!(tenure.is_over() && r.tenure().is_none());
}

#[test]
fn only_the_tenure_that_leads_shows_files_and_logs_records() {
    let (mut t, a) = stored();
    let real = t.reps[a].tenure().unwrap().clone();
    let mut earlier = real.fence();
    earlier.term -= 1;
    let over = Tenure::new(real.fence());
    over.end();
    let known = |r: &mut Replica| {
        let e = r.engine().unwrap();
        let id = e.begin(BeginOptions::new(Isolation::ReadCommitted));
        let read = e.read(id, &key(5)).unwrap().done().expect("no wait");
        let known = matches!(read, Memory::Has(None));
        e.rollback(id).unwrap();
        known
    };
    let record = Record::Freeze {
        bucket: BUCKET,
        base: 1,
    };
    for (tenure, holds) in [(Tenure::new(earlier), false), (over, false), (real, true)] {
        let (r, n, h) = (&mut t.reps[a], &mut t.nodes[a], &mut t.hosts[a]);
        assert_eq!(r.log_record(&tenure, &record, n, h).is_some(), holds);
        r.show(&tenure, BUCKET, None);
        assert_eq!(known(r), holds, "{tenure:?}");
    }
}

#[test]
fn a_follower_hands_out_the_part_an_install_record_covers_once() {
    let (mut t, a) = stored();
    assert!(t.reps[a].buckets().eq([BUCKET]));
    let b = (a + 1) % 3;
    let tenure = t.reps[a].tenure().unwrap().clone();
    let log = |t: &mut Three, record: &Record| {
        let (r, n, h) = (&mut t.reps[a], &mut t.nodes[a], &mut t.hosts[a]);
        r.log_record(&tenure, record, n, h).unwrap();
        n.close_windows(&mut r.host(h));
        for _ in 0..20 {
            t.tick(&[0, 1, 2]);
        }
    };
    t.write(a, 1);
    let (bucket, base) = (BUCKET, 1);
    log(&mut t, &Record::Freeze { bucket, base });
    let work = t.reps[b].fold_work(BUCKET).unwrap();
    let [part] = &work.frozen[..] else {
        panic!("one frozen part");
    };
    let freeze_index = part.index();
    assert!(t.reps[b].take_gone().is_empty());
    let installed = Installed {
        bucket,
        freeze_index,
        folds: Vec::new(),
        floor: Timestamp::ZERO,
        settled: freeze_index,
        purge: 0,
        needs: u64::MAX,
    };
    log(&mut t, &Record::Installed(installed));
    let gone: Vec<Index> = t.reps[b].take_gone().iter().map(|f| f.index()).collect();
    assert_eq!(gone, [freeze_index]);
    assert!(t.reps[b].take_gone().is_empty());
}

#[test]
fn the_log_is_purged_up_to_what_the_member_furthest_behind_lacks() {
    let (t, a) = stored();
    purge_beside(t, a, (a + 1) % 3);
    // A learner counts as a voter does.
    let learners = [3].into();
    let voters = Membership::new([1, 2]);
    let (t, a) = stored_by(&Membership { learners, ..voters });
    purge_beside(t, a, 2);
}

fn purge_beside(mut t: Three, a: usize, behind: usize) {
    let first = |t: &Three| t.nodes[a].raft(G).unwrap().first_index();
    // Nothing in memory needs the log: the newest install record is the bound, then the member.
    let install = |t: &mut Three| {
        let (r, n, h) = (&mut t.reps[a], &mut t.nodes[a], &mut t.hosts[a]);
        let tenure = r.tenure().unwrap().clone();
        r.log_installed(&tenure, BUCKET, 0, Vec::new(), 0, n, h)
            .unwrap();
        n.close_windows(&mut r.host(h));
        t.exchange();
        t.reps[a].purge(&mut t.nodes[a], &mut t.hosts[a]);
        t.nodes[a].raft(G).unwrap().last_index()
    };
    let before = first(&t);
    let one = install(&mut t);
    assert_eq!(first(&t), before, "no install record was applied before it");
    install(&mut t);
    assert_eq!(first(&t), one);
    t.cut.insert((a as NodeId + 1, behind as NodeId + 1));
    let has = t.nodes[a].raft(G).unwrap().matched(behind as NodeId + 1);
    install(&mut t);
    install(&mut t);
    install(&mut t);
    assert_eq!(first(&t), has.unwrap() + 1);
}

#[test]
fn a_node_that_replays_only_an_install_record_is_above_every_commit_before_it() {
    let (mut t, a) = stored();
    t.write(a, 1);
    t.exchange();
    let newest = t.reps[a].memory().latest(&key(0)).unwrap().ts;
    let (r, n, h) = (&mut t.reps[a], &mut t.nodes[a], &mut t.hosts[a]);
    let tenure = r.tenure().unwrap().clone();
    r.log_installed(&tenure, BUCKET, 0, Vec::new(), 0, n, h)
        .unwrap();
    n.close_windows(&mut r.host(h));
    t.exchange();
    // Its clock is far behind, and the log that held the commit is gone.
    let mut later = Replica::with_files(pscale_txn::Settings::default(), G, &Layout::one(BUCKET));
    assert!(later.now() < newest);
    let record = Applied {
        group: G,
        term: tenure.fence().term,
        index: 1_000,
        ordinal: 0,
        db: 0,
        data: &t.hosts[a].record,
    };
    later.apply(&record).unwrap();
    assert!(later.now() > newest);
}

#[test]
fn a_tenure_ends_when_the_leader_steps_down_before_any_later_entry() {
    let (mut t, a) = stored();
    let tenure = t.reps[a].tenure().unwrap().clone();
    let term = tenure.fence().term;
    for j in (0..3).filter(|&j| j != a) {
        t.cut.insert((a as NodeId + 1, j as NodeId + 1));
        t.cut.insert((j as NodeId + 1, a as NodeId + 1));
    }
    for _ in 0..3_000 {
        assert_eq!(t.leader(&[a]).is_none(), tenure.is_over());
        t.tick(&[a]);
    }
    assert!(tenure.is_over() && t.reps[a].tenure().is_none());
    let raft = t.nodes[a].raft(G).unwrap();
    assert_eq!(raft.term_at(raft.last_index()), Some(term));
}
