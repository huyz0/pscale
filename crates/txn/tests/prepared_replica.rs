//! AC-4, step by step on three nodes: a prepared transaction outlives its leader.

mod three;

use pscale_clock::Timestamp;
use pscale_txn::{
    Branch, Current, LockMode, Outcome, RowLock, Standing, TxnId, TxnParts, WaitPolicy,
};
use three::*;

/// The database of every key.
const DB: u64 = 10;

const RC: Isolation = Isolation::ReadCommitted;

fn far(b: Branch) -> Branch {
    Branch { group: G + 1, ..b }
}

/// Prepares `id` on `l` with a part in another group; whether the log took it.
fn prepare(t: &mut Three, l: usize, id: TxnId) -> Result<Branch, TxnError> {
    let branch = t.reps[l].branch(id).expect("leads");
    let parts = TxnParts {
        branch,
        decider: branch,
        others: vec![far(branch)],
    };
    let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
    assert!(t.reps[l].prepare(id, parts, n, h)?);
    Ok(branch)
}

/// Closes `l`'s window and lets everyone hear of it.
fn flush(t: &mut Three, l: usize) {
    let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
    n.close_windows(&mut t.reps[l].host(h));
    t.exchange();
}

fn resolve(t: &mut Three, l: usize, b: Branch, commit_ts: Option<Timestamp>) -> TxnId {
    let e = t.reps[l].engine().expect("serving");
    let (prepared_at, _) = e.in_doubt().find(|(_, p)| p.branch == b).expect("in doubt");
    let o = Outcome {
        branch: b,
        db: DB,
        prepared_at,
        commit_ts,
        others: vec![far(b)],
        keep_from: 0,
    };
    let (n, h) = (&mut t.nodes[l], &mut t.hosts[l]);
    let id = t.reps[l].log_outcome(o, n, h).expect("the log takes it");
    flush(t, l);
    id
}

#[test]
fn a_new_leader_has_the_locks_and_the_moves_before_it_serves() {
    let mut t = Three::new();
    t.error = Some(std::time::Duration::ZERO);
    let l = t.serving(&[0, 1, 2]);
    t.write(l, 1);
    t.exchange();
    assert_eq!(t.reps[l].take_acked().count(), 1);
    let e = t.reps[l].engine().unwrap();
    let id = e.begin(BeginOptions::new(RC));
    e.write(id, &key(0), None, true).unwrap();
    e.write(id, &key(1), Some(&[1]), true).unwrap();
    e.note_move(id, &key(0), &key(1)).unwrap();
    let share = e.lock_row(id, &key(2), LockMode::KeyShare, WaitPolicy::Block);
    assert_eq!(share, Ok(Step::Done(RowLock::Locked)));
    e.lock_object(id, &key(3), LockMode::Share).unwrap();
    let b = prepare(&mut t, l, id).unwrap();
    assert!(t.reps[l].take_prepared().is_empty(), "not durable yet");
    flush(&mut t, l);
    assert_eq!(t.reps[l].take_prepared().len(), 1);
    assert_eq!(t.reps[l].take_acked().count(), 0, "not committed");

    // The leader is cut off; another has everything.
    for i in (1..=3).filter(|i| *i != l as NodeId + 1) {
        t.cut.insert((l as NodeId + 1, i));
        t.cut.insert((i, l as NodeId + 1));
    }
    let rest: Vec<usize> = (0..3).filter(|i| *i != l).collect();
    let n = t.serving(&rest);
    let e = t.reps[n].engine().unwrap();
    let Standing::Prepared(ts) = e.standing(&b) else {
        panic!("lost: {:?}", e.standing(&b));
    };
    let w = e.begin(BeginOptions::new(RC));
    let view = e.view(w).unwrap();
    assert!(view.ts() > ts);
    let waits = |s: Result<Step<RowLock>, TxnError>| matches!(s, Ok(Step::Wait(_)));
    let block = WaitPolicy::Block;
    assert!(waits(e.lock_row(w, &key(2), LockMode::Update, block)));
    let weak = e.lock_row(w, &key(2), LockMode::NoKeyUpdate, block);
    assert_eq!(weak, Ok(Step::Done(RowLock::Locked)));
    assert!(matches!(
        e.lock_object(w, &key(3), LockMode::Update),
        Ok(Step::Wait(_))
    ));
    assert!(matches!(e.read(w, &key(1)), Ok(Step::Wait(_))));
    assert!(matches!(
        e.lock_current(w, view, &key(0), LockMode::Update),
        Ok(Step::Wait(_))
    ));

    let told = resolve(&mut t, n, b, Some(ts));
    assert_eq!(t.reps[n].take_prepared().first().map(|p| p.0), Some(told));
    let e = t.reps[n].engine().unwrap();
    assert_eq!(e.standing(&b), Standing::Decided(Some(ts)));
    assert_eq!(e.take_woken(), [w]);
    // It committed below the statement's snapshot, which then sees it done.
    assert_eq!(
        e.lock_current(w, view, &key(1), LockMode::Update),
        Ok(Step::Done(Current::Same))
    );
    assert_eq!(
        e.lock_object(w, &key(3), LockMode::Update),
        Ok(Step::Done(()))
    );
    // The old leader hears of it when it is back.
    t.cut.clear();
    for _ in 0..50 {
        t.tick(&[0, 1, 2]);
    }
    for i in 0..3 {
        let m = t.reps[i].memory();
        assert_eq!(m.latest(&key(0)).unwrap().value, None);
        assert_eq!(m.latest(&key(1)).unwrap().value, Some(&[1][..]), "{i}");
    }
}

#[test]
fn a_prepare_lost_with_its_leader_is_unknown_and_one_it_logged_comes_back() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let all = |t: &mut Three, cut: bool| {
        for i in (1..=3).filter(|i| *i != l as NodeId + 1) {
            if cut {
                t.cut.insert((l as NodeId + 1, i));
            }
        }
        if !cut {
            t.cut.clear();
        }
    };
    let e = t.reps[l].engine().unwrap();
    let id = e.begin(BeginOptions::new(RC));
    e.write(id, &key(0), Some(&[9]), false).unwrap();
    // Proposed, and nobody hears of it.
    all(&mut t, true);
    let b = prepare(&mut t, l, id).unwrap();
    flush(&mut t, l);
    let rest: Vec<usize> = (0..3).filter(|i| *i != l).collect();
    let n = t.serving(&rest);
    let e = t.reps[n].engine().unwrap();
    assert_eq!(e.standing(&b), Standing::None);
    all(&mut t, false);
    for _ in 0..50 {
        t.tick(&[0, 1, 2]);
    }
    assert_eq!(t.reps[l].take_unknown(), [id]);
    assert!(t.reps[l].take_prepared().is_empty());
    // It is free here, and for good.
    let v = t.write(n, 3);
    t.exchange();
    assert_eq!(t.reps[n].take_acked().collect::<Vec<_>>(), [v]);
}

#[test]
fn a_node_that_does_not_serve_prepares_nothing() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let n = (l + 1) % 3;
    assert_eq!(t.reps[n].branch(1), None);
    let b = Branch {
        group: G,
        term: 1,
        id: 1,
    };
    let parts = TxnParts {
        branch: b,
        decider: b,
        others: vec![],
    };
    let (node, h) = (&mut t.nodes[n], &mut t.hosts[n]);
    let r = t.reps[n].prepare(1, parts, node, h);
    assert_eq!(r, Err(TxnError::NoSuchTxn));
    let o = Outcome {
        branch: b,
        db: DB,
        prepared_at: 1,
        commit_ts: None,
        others: vec![],
        keep_from: 0,
    };
    assert_eq!(t.reps[n].log_outcome(o, node, h), None);
}

#[test]
fn an_aborted_one_leaves_nothing_on_any_node() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    t.write(l, 1);
    t.exchange();
    let e = t.reps[l].engine().unwrap();
    let id = e.begin(BeginOptions::new(RC));
    e.write(id, &key(0), Some(&[9]), false).unwrap();
    let b = prepare(&mut t, l, id).unwrap();
    flush(&mut t, l);
    resolve(&mut t, l, b, None);
    let v = t.write(l, 3);
    for _ in 0..20 {
        t.tick(&[0, 1, 2]);
    }
    assert!(t.reps[l].take_acked().any(|a| a == v));
    for r in &t.reps {
        assert_eq!(r.memory().latest(&key(0)).unwrap().value, Some(&[3][..]));
        assert_eq!(r.memory().versions(), 2);
    }
}

/// AC-5: whoever leads says which outcomes are over, and the others forget them too.
#[test]
fn followers_forget_the_outcomes_that_the_leader_released() {
    let mut t = Three::new();
    let l = t.serving(&[0, 1, 2]);
    let prepared = |t: &mut Three, k: u8| {
        let e = t.reps[l].engine().unwrap();
        let id = e.begin(BeginOptions::new(RC));
        e.write(id, &key(k), Some(&[9]), false).unwrap();
        let b = prepare(t, l, id).unwrap();
        flush(t, l);
        b
    };
    let decide = |t: &mut Three, k: u8| {
        let b = prepared(t, k);
        resolve(t, l, b, None);
        b
    };
    let kept = |t: &Three| -> Vec<Vec<Branch>> {
        let of = |r: &Replica| r.kept_outcomes().map(|(_, o)| o.branch).collect();
        t.reps.iter().map(of).collect()
    };
    let calm = |t: &mut Three| (0..20).for_each(|_| t.tick(&[0, 1, 2]));
    let (one, two) = (decide(&mut t, 0), decide(&mut t, 1));
    calm(&mut t);
    assert_eq!(kept(&t), vec![vec![one, two]; 3]);
    t.reps[l].engine().unwrap().release_outcome(&one);
    let three = decide(&mut t, 2);
    calm(&mut t);
    assert_eq!(kept(&t), vec![vec![two, three]; 3]);
    // With none left the next says so of all before it.
    for b in [two, three] {
        t.reps[l].engine().unwrap().release_outcome(&b);
    }
    let four = decide(&mut t, 3);
    calm(&mut t);
    assert_eq!(kept(&t), vec![vec![four]; 3]);
    // Also when the last of them is the last entry of the log.
    let [five, six] = [4, 5].map(|k| prepared(&mut t, k));
    calm(&mut t);
    resolve(&mut t, l, five, None);
    calm(&mut t);
    for b in [four, five] {
        t.reps[l].engine().unwrap().release_outcome(&b);
    }
    resolve(&mut t, l, six, None);
    calm(&mut t);
    assert_eq!(kept(&t), vec![vec![six]; 3]);
}
