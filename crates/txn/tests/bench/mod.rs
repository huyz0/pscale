//! One engine over two rows, `a` and `b`, driven by hand, for transactions over several groups.

#![allow(dead_code)]

use std::ops::{Bound, ControlFlow};

use pscale_clock::Timestamp;
use pscale_sim::SimTime;
use pscale_txn::{
    BeginOptions, Branch, Commit, CommitLog, CommitRecord, Engine, Isolation, LockMode, Outcome,
    Prepare, RowLock, Settings, Standing, Step, TxnError, TxnId, TxnParts, WaitPolicy,
};

pub const RC: Isolation = Isolation::ReadCommitted;
pub const RR: Isolation = Isolation::RepeatableRead;

#[derive(Default)]
pub struct Log(pub Vec<CommitRecord>);

impl CommitLog for Log {
    fn append(&mut self, r: &CommitRecord) {
        self.0.push(r.clone());
    }
}

pub struct Bench {
    pub e: Engine,
    pub log: Log,
    pub ms: u64,
    /// The test sets the clock, with its error.
    pub bounded: bool,
}

pub fn branch(id: TxnId) -> Branch {
    Branch {
        group: 1,
        term: 1,
        id,
    }
}

pub fn parts(id: TxnId, others: &[Branch]) -> TxnParts {
    TxnParts {
        branch: branch(id),
        decider: branch(id),
        others: others.to_vec(),
    }
}

pub fn outcome(id: TxnId, prepared_at: u64, commit_ts: Option<Timestamp>) -> Outcome {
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
    pub fn new() -> Self {
        Self::with(Settings::default())
    }

    pub fn with(s: Settings) -> Self {
        let mut b = Self {
            e: Engine::new(s, Timestamp::ZERO),
            log: Log::default(),
            ms: 0,
            bounded: false,
        };
        b.put(b"a", b"1");
        b.put(b"b", b"1");
        b
    }

    pub fn begin(&mut self, level: Isolation) -> TxnId {
        // A clock given with its error stays as the test set it.
        if !self.bounded {
            self.ms += 1;
            self.e.advance(SimTime::from_nanos(self.ms * 1_000_000));
        }
        self.begin_at(level)
    }

    /// The same while the clock stands.
    pub fn begin_at(&mut self, level: Isolation) -> TxnId {
        self.e.begin(BeginOptions::new(level))
    }

    pub fn write(&mut self, t: TxnId, k: &[u8], v: Option<&[u8]>) {
        assert_eq!(self.e.write(t, k, v, false), Ok(Step::Done(())));
    }

    pub fn commit(&mut self, t: TxnId) -> Timestamp {
        let Ok(Commit::Pending(ts)) = self.e.commit(t, &mut self.log) else {
            panic!("it had writes");
        };
        self.e.on_durable(t);
        ts
    }

    pub fn put(&mut self, k: &[u8], v: &[u8]) -> Timestamp {
        let t = self.begin(RC);
        self.write(t, k, Some(v));
        self.commit(t)
    }

    /// Prepares `t` durably at log index `at`.
    pub fn prepare(&mut self, t: TxnId, at: u64) -> Prepare {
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

    pub fn read(&mut self, t: TxnId, k: &[u8]) -> Step<Option<Vec<u8>>> {
        let step = self.e.read(t, k).unwrap();
        step.map(|m| m.has().expect("no files").map(<[u8]>::to_vec))
    }

    pub fn scan(&mut self, t: TxnId) -> Step<usize> {
        let (mut n, all) = (0, Bound::Unbounded);
        let step = self.e.scan(t, all, all, |_, _| {
            n += 1;
            ControlFlow::Continue(())
        });
        step.unwrap().map(|_| n)
    }

    pub fn lock(&mut self, t: TxnId, k: &[u8], mode: LockMode) -> Result<Step<RowLock>, TxnError> {
        self.e.lock_row(t, k, mode, WaitPolicy::Block)
    }
}

pub fn one() -> Step<Option<Vec<u8>>> {
    Step::Done(Some(b"1".to_vec()))
}
