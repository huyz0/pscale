//! A harness for step-by-step isolation tests, written the way Postgres's
//! isolation specs are: sessions, steps, and the outcome each step must have.

#![allow(dead_code)]

pub mod dsg;
pub mod txlog;

use std::ops::{Bound, ControlFlow};

use pscale_clock::Timestamp;
use pscale_sim::SimTime;
use pscale_txn::{
    BeginOptions, Commit, CommitLog, CommitRecord, Engine, Isolation, LockMode, RowLock, Settings,
    Step, TxnError, TxnId, WaitPolicy,
};

/// A log that remembers what was appended; the test decides when it is durable.
#[derive(Default)]
pub struct VecLog(pub Vec<CommitRecord>);

impl CommitLog for VecLog {
    fn append(&mut self, record: &CommitRecord) {
        self.0.push(record.clone());
    }
}

pub struct H {
    pub e: Engine,
    /// A real three-node txlog group: every commit goes through it.
    pub log: txlog::TxlogLog,
    t: u64,
}

/// Data of an engine without files is all in memory.
pub const NO_FILES: &str = "no files";

pub const LEVELS: [Isolation; 3] = [
    Isolation::ReadCommitted,
    Isolation::RepeatableRead,
    Isolation::Serializable,
];

impl H {
    /// Keys "1" = 10 and "2" = 20, Hermitage's starting table.
    pub fn hermitage() -> Self {
        let mut h = H::with(Settings::default());
        h.setup(&[(b"1", b"10"), (b"2", b"20")]);
        h
    }

    pub fn with(settings: Settings) -> Self {
        H {
            e: Engine::new(settings, Timestamp::ZERO),
            log: txlog::TxlogLog::new(),
            t: 0,
        }
    }

    pub fn setup(&mut self, rows: &[(&[u8], &[u8])]) {
        let t = self.begin(Isolation::ReadCommitted);
        for (k, v) in rows {
            self.write(t, k, v);
        }
        self.commit(t);
    }

    fn tick(&mut self) {
        self.t += 1_000;
        self.e.advance(SimTime::from_nanos(self.t * 1_000));
    }

    pub fn begin(&mut self, iso: Isolation) -> TxnId {
        self.tick();
        self.e.begin(BeginOptions::new(iso))
    }

    pub fn begin_opts(&mut self, opts: BeginOptions) -> TxnId {
        self.tick();
        self.e.begin(opts)
    }

    pub fn try_read(&mut self, t: TxnId, k: &[u8]) -> Result<Step<Option<Vec<u8>>>, TxnError> {
        self.tick();
        Ok(match self.e.read(t, k)? {
            Step::Done(v) => Step::Done(v.has().expect(NO_FILES).map(<[u8]>::to_vec)),
            Step::Wait(w) => Step::Wait(w),
        })
    }

    /// A read that must finish; returns the value as text.
    pub fn read(&mut self, t: TxnId, k: &[u8]) -> Option<String> {
        match self.try_read(t, k).expect("read failed") {
            Step::Done(v) => v.map(|v| String::from_utf8(v).unwrap()),
            Step::Wait(w) => panic!("read waits for {w}"),
        }
    }

    pub fn scan(&mut self, t: TxnId) -> Result<Step<Vec<(String, String)>>, TxnError> {
        self.tick();
        let mut rows = Vec::new();
        let step = self.e.scan(t, Bound::Unbounded, Bound::Unbounded, |k, v| {
            rows.push((
                String::from_utf8(k.to_vec()).unwrap(),
                String::from_utf8(v.to_vec()).unwrap(),
            ));
            ControlFlow::Continue(())
        })?;
        Ok(match step {
            Step::Done(m) => {
                m.has().expect(NO_FILES);
                Step::Done(rows)
            }
            Step::Wait(w) => Step::Wait(w),
        })
    }

    pub fn try_write(
        &mut self,
        t: TxnId,
        k: &[u8],
        v: Option<&[u8]>,
    ) -> Result<Step<()>, TxnError> {
        self.tick();
        self.e.write(t, k, v, false)
    }

    /// A write that must finish.
    pub fn write(&mut self, t: TxnId, k: &[u8], v: &[u8]) {
        assert_eq!(
            self.try_write(t, k, Some(v)),
            Ok(Step::Done(())),
            "write {:?}",
            k
        );
    }

    pub fn lock(
        &mut self,
        t: TxnId,
        k: &[u8],
        mode: LockMode,
        policy: WaitPolicy,
    ) -> Result<Step<RowLock>, TxnError> {
        self.tick();
        self.e.lock_row(t, k, mode, policy)
    }

    /// Commits and makes the record durable at once.
    pub fn try_commit(&mut self, t: TxnId) -> Result<Commit, TxnError> {
        self.tick();
        let c = self.e.commit(t, &mut self.log)?;
        if let Commit::Pending(_) = c {
            self.e.on_durable(t);
            self.log.check_followers(&self.e);
        }
        Ok(c)
    }

    pub fn commit(&mut self, t: TxnId) {
        let c = self.try_commit(t).expect("commit failed");
        assert!(matches!(c, Commit::Done(_) | Commit::Pending(_)), "{c:?}");
    }

    pub fn woken(&mut self) -> Vec<TxnId> {
        self.e.take_woken()
    }
}
