//! AC-3 and AC-13, step by step on one engine: what a prepared transaction holds, what its
//! outcome does, and what a replayed one is like.

use std::ops::{Bound, ControlFlow};

use pscale_clock::Timestamp;
use pscale_sim::SimTime;
use pscale_txn::{
    BeginOptions, Branch, Commit, CommitLog, CommitRecord, Current, Engine, Insert, Isolation,
    Layout, LockMode, Outcome, Prepare, RecordError, RowLock, Settings, Standing, Step, TxnError,
    TxnId, TxnParts, WaitPolicy,
};

const RC: Isolation = Isolation::ReadCommitted;
const RR: Isolation = Isolation::RepeatableRead;

#[derive(Default)]
struct Log(Vec<CommitRecord>);

impl CommitLog for Log {
    fn append(&mut self, r: &CommitRecord) {
        self.0.push(r.clone());
    }
}

struct Bench {
    e: Engine,
    log: Log,
    ms: u64,
}

fn branch(id: TxnId) -> Branch {
    Branch {
        group: 1,
        term: 1,
        id,
    }
}

fn parts(id: TxnId, others: &[Branch]) -> TxnParts {
    TxnParts {
        branch: branch(id),
        decider: branch(id),
        others: others.to_vec(),
    }
}

fn outcome(id: TxnId, prepared_at: u64, commit_ts: Option<Timestamp>) -> Outcome {
    Outcome {
        branch: branch(id),
        db: 0,
        prepared_at,
        commit_ts,
        others: vec![],
        keep_from: 0,
    }
}

impl Bench {
    fn new() -> Self {
        Self::with(Settings::default())
    }

    fn with(s: Settings) -> Self {
        let mut b = Self {
            e: Engine::new(s, Timestamp::ZERO),
            log: Log::default(),
            ms: 0,
        };
        b.put(b"a", b"1");
        b.put(b"b", b"1");
        b
    }

    fn begin(&mut self, level: Isolation) -> TxnId {
        self.ms += 1;
        self.e.advance(SimTime::from_nanos(self.ms * 1_000_000));
        self.e.begin(BeginOptions::new(level))
    }

    fn write(&mut self, t: TxnId, k: &[u8], v: Option<&[u8]>) {
        assert_eq!(self.e.write(t, k, v, false), Ok(Step::Done(())));
    }

    fn commit(&mut self, t: TxnId) -> Timestamp {
        let Ok(Commit::Pending(ts)) = self.e.commit(t, &mut self.log) else {
            panic!("it had writes");
        };
        self.e.on_durable(t);
        ts
    }

    fn put(&mut self, k: &[u8], v: &[u8]) -> Timestamp {
        let t = self.begin(RC);
        self.write(t, k, Some(v));
        self.commit(t)
    }

    /// Prepares `t` durably at log index `at`.
    fn prepare(&mut self, t: TxnId, at: u64) -> Prepare {
        let mut record = None;
        let ts = self
            .e
            .prepare(t, parts(t, &[]), |p| record = Some(p.clone()));
        let p = record.expect("appended");
        assert_eq!(ts, Ok(Some(p.ts)));
        assert_eq!(self.e.standing(&branch(t)), Standing::Preparing);
        self.e.on_prepared(t, at);
        assert_eq!(self.e.standing(&branch(t)), Standing::Prepared(p.ts));
        p
    }

    fn read(&mut self, t: TxnId, k: &[u8]) -> Step<Option<Vec<u8>>> {
        let step = self.e.read(t, k).unwrap();
        step.map(|m| m.has().expect("no files").map(<[u8]>::to_vec))
    }

    fn scan(&mut self, t: TxnId) -> Step<usize> {
        let (mut n, all) = (0, Bound::Unbounded);
        let step = self.e.scan(t, all, all, |_, _| {
            n += 1;
            ControlFlow::Continue(())
        });
        step.unwrap().map(|_| n)
    }

    fn lock(&mut self, t: TxnId, k: &[u8], mode: LockMode) -> Result<Step<RowLock>, TxnError> {
        self.e.lock_row(t, k, mode, WaitPolicy::Block)
    }
}

fn one() -> Step<Option<Vec<u8>>> {
    Step::Done(Some(b"1".to_vec()))
}

#[test]
fn readers_at_or_above_a_prepare_wait_and_those_below_do_not_see_it() {
    let mut b = Bench::new();
    let before = b.begin(RR);
    assert_eq!(b.read(before, b"b"), one());
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"2"));
    let p = b.prepare(t, 9);
    assert_eq!(b.read(before, b"a"), one());
    assert_eq!(b.scan(before), Step::Done(2));
    let after = b.begin(RR);
    assert_eq!(b.read(after, b"b"), one(), "another key");
    assert_eq!(b.read(after, b"a"), Step::Wait(t));
    assert_eq!(b.scan(after), Step::Wait(t));
    let view = b.e.view(after).unwrap();
    assert_eq!(b.e.shared_read(after, view, b"a"), None);
    assert_eq!(b.e.shared_version(after, view, b"a"), None);
    // It commits later than the reader's snapshot: the reader never sees it.
    let ts = Timestamp::from_u64(view.ts().as_u64() + 1);
    b.e.resolve(outcome(t, 9, Some(ts)), 10).unwrap();
    assert_eq!(b.e.take_woken(), [after]);
    assert_eq!(b.read(after, b"a"), one());
    assert!(p.ts < view.ts());
    let last = b.begin(RC);
    assert_eq!(b.read(last, b"a"), Step::Done(Some(b"2".to_vec())));
    assert_eq!(b.e.standing(&branch(t)), Standing::None);
}

#[test]
fn a_prepared_transaction_keeps_its_locks_until_its_outcome() {
    for commits in [true, false] {
        let mut b = Bench::new();
        let t = b.begin(RC);
        b.write(t, b"a", Some(b"2"));
        assert_eq!(
            b.lock(t, b"b", LockMode::KeyShare),
            Ok(Step::Done(RowLock::Locked))
        );
        assert_eq!(
            b.e.lock_object(t, b"table", LockMode::Share),
            Ok(Step::Done(()))
        );
        let p = b.prepare(t, 9);
        // Only an outcome ends it.
        assert_eq!(b.e.rollback(t), Err(TxnError::NoSuchTxn));
        assert_eq!(b.e.rollback_to(t, 0), Err(TxnError::NoSuchTxn));
        assert_eq!(b.e.read(t, b"a"), Err(TxnError::NoSuchTxn));
        assert_eq!(b.e.commit(t, &mut Log::default()), Err(TxnError::NoSuchTxn));
        assert!(!b.e.abort_committing(t));
        b.e.on_durable(t);
        let (u, v, w) = (b.begin(RC), b.begin(RC), b.begin(RC));
        assert_eq!(
            b.lock(u, b"a", LockMode::KeyShare),
            Ok(Step::Done(RowLock::Locked))
        );
        assert_eq!(b.lock(u, b"a", LockMode::Share), Ok(Step::Wait(t)));
        assert_eq!(
            b.lock(v, b"b", LockMode::NoKeyUpdate),
            Ok(Step::Done(RowLock::Locked))
        );
        assert_eq!(b.lock(v, b"b", LockMode::Update), Ok(Step::Wait(t)));
        assert_eq!(
            b.e.lock_object(w, b"table", LockMode::Update),
            Ok(Step::Wait(t))
        );
        b.e.resolve(outcome(t, 9, commits.then_some(p.ts)), 10)
            .unwrap();
        let mut woken = b.e.take_woken();
        woken.sort_unstable();
        assert_eq!(woken, [u, v, w]);
        b.e.statement(u).unwrap();
        assert_eq!(
            b.lock(v, b"b", LockMode::Update),
            Ok(Step::Done(RowLock::Locked))
        );
        assert_eq!(
            b.e.lock_object(w, b"table", LockMode::Update),
            Ok(Step::Done(()))
        );
        assert_eq!(
            b.lock(u, b"a", LockMode::Share),
            Ok(Step::Done(RowLock::Locked))
        );
        let want = if commits { b"2" } else { b"1" };
        assert_eq!(b.read(u, b"a"), Step::Done(Some(want.to_vec())));
        for t in [u, v, w] {
            b.e.rollback(t).unwrap();
        }
        assert_eq!(b.e.open(), 0);
    }
}

#[test]
fn an_outcome_lands_below_later_commits_and_the_group_goes_on_above_it() {
    let mut b = Bench::new();
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"2"));
    let p = b.prepare(t, 9);
    let other = b.put(b"b", b"3");
    assert!(other > p.ts);
    b.e.resolve(outcome(t, 9, Some(p.ts)), 10).unwrap();
    let newest = |b: &Bench, k: &[u8]| b.e.newest_version(k).has().unwrap();
    assert_eq!((newest(&b, b"a"), newest(&b, b"b")), (p.ts, other));
    // Another group prepared far ahead of this one's clock.
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"4"));
    b.prepare(t, 11);
    let ahead = Timestamp::from_parts(1_000_000_000, 0);
    b.e.resolve(outcome(t, 11, Some(ahead)), 12).unwrap();
    let r = b.begin(RR);
    assert_eq!(b.read(r, b"a"), Step::Done(Some(b"4".to_vec())));
    assert!(b.put(b"b", b"5") > ahead);
}

#[test]
fn a_replayed_prepare_is_like_the_leader_s_own() {
    let mut b = Bench::new();
    let t = b.begin(RC);
    b.write(t, b"a", None);
    b.write(t, b"c", Some(b"1"));
    b.e.note_move(t, b"a", b"c").unwrap();
    b.lock(t, b"b", LockMode::Share).unwrap();
    let old = b.begin(RC);
    let view = b.e.view(old).unwrap();
    let bytes = b.e.memory_bytes();
    let p = b.prepare(t, 9);
    assert_eq!(b.e.memory_bytes(), bytes, "charged as before");

    let mut f = Bench::new();
    let empty = f.e.memory_bytes();
    f.e.replay_prepare(p.clone(), 9);
    assert_eq!(f.e.memory_bytes(), bytes);
    assert_eq!(f.e.standing(&branch(t)), Standing::Prepared(p.ts));
    assert_eq!(f.e.in_doubt().collect::<Vec<_>>(), [(9, &p)]);
    // Its leader changes: it stays, and what was open or on its way goes.
    let (open, going) = (f.begin(RC), f.begin(RC));
    f.write(going, b"d", Some(b"1"));
    f.e.prepare(going, parts(going, &[]), |_| {}).unwrap();
    assert_eq!(f.e.step_down(), [going]);
    assert_eq!(f.e.read(open, b"b"), Err(TxnError::NoSuchTxn));
    assert_eq!(f.e.standing(&branch(going)), Standing::None);
    assert_eq!(f.e.memory_bytes(), bytes);

    for b in [&mut b, &mut f] {
        let w = b.begin(RC);
        // The view of a statement that began before the prepare.
        let v = b.e.view(w).unwrap();
        let v = if b.e.view(old).is_ok() { view } else { v };
        let Ok(Step::Wait(holder)) = b.e.lock_current(w, v, b"a", LockMode::Update) else {
            panic!("locked");
        };
        assert!(matches!(b.lock(w, b"b", LockMode::NoKeyUpdate), Ok(Step::Wait(h)) if h == holder));
        assert_eq!(
            b.lock(w, b"b", LockMode::Share),
            Ok(Step::Done(RowLock::Locked))
        );
        assert_eq!(
            b.e.insert_unique(w, b"c", b"9", None).unwrap(),
            Step::Wait(holder)
        );
        // It waits for the row, which moves to another key.
        assert_eq!(
            b.e.lock_current(w, v, b"a", LockMode::Update),
            Ok(Step::Wait(holder))
        );
        let ts = Timestamp::from_u64(v.ts().as_u64().max(p.ts.as_u64()) + 1);
        b.e.resolve(outcome(t, 9, Some(ts)), 10).unwrap();
        assert_eq!(
            b.e.lock_current(w, v, b"a", LockMode::Update),
            Ok(Step::Done(Current::Changed(Box::from(&b"c"[..]))))
        );
        let exists = b.e.insert_unique(w, b"c", b"9", None).unwrap();
        assert_eq!(exists.map(|m| m.has()), Step::Done(Some(Insert::Exists)));
        b.e.rollback(w).unwrap();
    }
    assert!(f.e.memory_bytes() > empty);
    assert_eq!(f.e.open(), 0);
}

#[test]
fn a_key_without_a_lock_has_one_writer_in_doubt() {
    // The catalog's version row: the newest commit wins.
    let mut b = Bench::new();
    let (t, u, v) = (b.begin(RC), b.begin(RC), b.begin(RC));
    for t in [t, u, v] {
        b.e.write_derived(t, b"version", Some(b"x")).unwrap();
    }
    let p = b.prepare(t, 9);
    assert_eq!(
        b.e.commit(u, &mut Log::default()),
        Err(TxnError::SerializationFailure)
    );
    let refused = b.e.prepare(v, parts(v, &[]), |_| panic!("not logged"));
    assert_eq!(refused, Err(TxnError::SerializationFailure));
    assert_eq!(b.e.open(), 1);
    b.put(b"other", b"1");
    b.e.resolve(outcome(t, 9, Some(p.ts)), 10).unwrap();
    let w = b.begin(RC);
    b.e.write_derived(w, b"version", Some(b"y")).unwrap();
    b.commit(w);
}

#[test]
fn what_may_not_prepare_is_rolled_back() {
    let mut b = Bench::new();
    let none = |_: &Prepare| panic!("not logged");
    let t = b.begin(Isolation::Serializable);
    b.write(t, b"a", Some(b"2"));
    let r = b.e.prepare(t, parts(t, &[]), none);
    assert_eq!(r, Err(TxnError::SerializableAcrossGroups));
    assert_eq!(TxnError::SerializableAcrossGroups.sqlstate(), "0A000");
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"2"));
    b.e.fail_statement(t);
    assert_eq!(b.e.prepare(t, parts(t, &[]), none), Ok(None));
    assert_eq!(
        b.e.prepare(t, parts(t, &[]), none),
        Err(TxnError::NoSuchTxn)
    );
    assert_eq!((b.e.open(), b.e.ssi_tracked()), (0, 0));
    b.put(b"a", b"3");
}

/// AC-13.
#[test]
fn full_memory_refuses_a_prepare_and_no_outcome() {
    let s = Settings {
        memtable_max_bytes: 200,
        ..Settings::default()
    };
    let mut b = Bench::new();
    b.e = Engine::with_files(s, Timestamp::ZERO, &Layout::default());
    let (t, u) = (b.begin(RC), b.begin(RC));
    b.write(t, b"a", Some(b"2"));
    b.write(u, b"b", Some(b"2"));
    let p = b.prepare(t, 9);
    b.put(b"c", &[0; 300]);
    let r = b.e.prepare(u, parts(u, &[]), |_| panic!("not logged"));
    assert_eq!(r, Err(TxnError::OutOfMemory));
    b.e.resolve(outcome(t, 9, Some(p.ts)), 10).unwrap();
    // One that wrote nothing takes no memory.
    let t = b.begin(RC);
    b.lock(t, b"a", LockMode::Share).unwrap();
    b.prepare(t, 11);
}

#[test]
fn a_prepare_the_log_refused_leaves_nothing() {
    let mut b = Bench::new();
    let before = b.e.memory_bytes();
    let t = b.begin(RC);
    b.write(t, b"a", Some(b"2"));
    b.e.prepare(t, parts(t, &[]), |_| {}).unwrap();
    let r = b.begin(RC);
    assert_eq!(b.read(r, b"a"), Step::Wait(t));
    assert!(b.e.abort_committing(t));
    assert_eq!(b.e.take_woken(), [r]);
    assert_eq!(b.read(r, b"a"), one());
    assert_eq!(b.e.standing(&branch(t)), Standing::None);
    assert_eq!(b.e.memory_bytes(), before);
    b.put(b"a", b"3");
}

#[test]
fn outcomes_are_kept_until_the_others_have_them() {
    let mut b = Bench::new();
    let far = Branch {
        group: 2,
        term: 5,
        id: 1,
    };
    let decide = |b: &mut Bench, at: u64, commit: bool, keep_from: u64| {
        let t = b.begin(RC);
        b.write(t, b"a", Some(b"2"));
        let p = b.prepare(t, at);
        let commit_ts = commit.then_some(p.ts);
        let o = Outcome {
            others: vec![far],
            keep_from,
            ..outcome(t, at, commit_ts)
        };
        b.e.resolve(o, at + 1).unwrap();
        (branch(t), Standing::Decided(commit_ts))
    };
    let kept = |b: &Bench| b.e.kept_outcomes().map(|(i, _)| i).collect::<Vec<_>>();
    let one = decide(&mut b, 10, true, 0);
    let two = decide(&mut b, 20, false, 11);
    let three = decide(&mut b, 30, true, 11);
    for (name, was) in [one, two, three] {
        assert_eq!(b.e.standing(&name), was);
    }
    assert_eq!(kept(&b), [11, 21, 31]);
    b.e.release_outcome(&two.0);
    b.e.release_outcome(&two.0);
    assert_eq!(kept(&b), [11, 31]);
    // The next one says that the first is over, on every node.
    decide(&mut b, 40, true, 31);
    assert_eq!(kept(&b), [31, 41]);
    assert_eq!(b.e.standing(&one.0), Standing::None);
    // It never says so of itself.
    decide(&mut b, 50, true, u64::MAX);
    assert_eq!(kept(&b), [51]);
}

#[test]
fn an_outcome_without_its_prepare_is_a_fault() {
    let mut b = Bench::new();
    let ts = Some(Timestamp::from_u64(5));
    let r = b.e.resolve(outcome(77, 9, ts), 10);
    assert_eq!(r, Err(RecordError::NoPrepare));
    assert!(r.unwrap_err().to_string().contains("never prepared"));
}

/// AC-2: the bytes of a one-group commit are what they were before prepares were.
#[test]
fn a_commit_record_s_bytes_have_not_changed() {
    let r = CommitRecord {
        txn: 7,
        commit_ts: Timestamp::from_u64(0x0102_0304_0506_0708),
        writes: vec![
            (Box::from(&b"key"[..]), Some(Box::from(&b"value"[..]))),
            (Box::from(&b"kez"[..]), None),
        ],
    };
    let mut out = Vec::new();
    r.encode_into(&mut out);
    let golden = b"\x01\x02\x03\x04\x05\x06\x07\x08\0\0\0\x02\0\0\0\x03key\0\0\0\x05value\
                   \0\0\0\x03kez\xff\xff\xff\xff";
    assert_eq!(out, golden);
}
