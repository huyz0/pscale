//! A harness for step-by-step isolation tests, written the way Postgres's
//! isolation specs are: sessions, steps, and the outcome each step must have.

#![allow(dead_code)]

pub mod dsg;
pub mod txlog;

use std::fmt::Debug;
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
    /// The serializable transactions.
    tracked: Vec<TxnId>,
    begun: Vec<TxnId>,
}

/// Whatever a test did, no key keeps its place once no transaction is open.
impl Drop for H {
    fn drop(&mut self) {
        for t in self.begun.drain(..) {
            let _ = self.e.rollback(t);
        }
        if self.e.open() == 0 && !std::thread::panicking() {
            assert_eq!(self.e.keys_in_use(), 0, "a key is left behind");
        }
    }
}

/// Data of an engine without files is all in memory.
pub const NO_FILES: &str = "no files";

pub const LEVELS: [Isolation; 3] = [
    Isolation::ReadCommitted,
    Isolation::RepeatableRead,
    Isolation::Serializable,
];

/// What the read beside others answers. It is asked before the same read alone, which may end
/// the transaction.
pub fn shared_read(e: &mut Engine, t: TxnId, k: &[u8]) -> Option<Option<Vec<u8>>> {
    let view = e.view(t).ok()?;
    let got = e.shared_read(t, view, k);
    // Together with others, and twice, it gets the same answer, up to where the caller has enough.
    let mut together = Vec::new();
    let all = e.shared_reads(t, view, &[k, b"no such key", k, k], |v| {
        together.push(v.expect(NO_FILES).map(<[u8]>::to_vec));
        if together.len() == 3 {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    let alone = got.as_ref().map(|_| ());
    assert_eq!(all, alone);
    let got = got?.has().expect(NO_FILES).map(<[u8]>::to_vec);
    assert_eq!(together, [got.clone(), None, got.clone()]);
    Some(got)
}

/// [`shared_read`] for a scan of everything. Own writes made out of key order are put in order
/// by the first scan alone: where there is no answer it asks again after one, of no rows.
pub fn shared_scan(e: &mut Engine, t: TxnId) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    scan_beside(e, t).or_else(|| {
        let none = (Bound::Included(&b""[..]), Bound::Excluded(&b""[..]));
        let one = |_: &[u8], _: &[u8]| panic!("a row of an empty range");
        e.scan_latest(t, none.0, none.1, one).ok()?;
        scan_beside(e, t)
    })
}

fn scan_beside(e: &mut Engine, t: TxnId) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let view = e.view(t).ok()?;
    let mut rows = Vec::new();
    let mut gone = Vec::new();
    let got = e.shared_scan(
        t,
        view,
        Bound::Unbounded,
        Bound::Unbounded,
        |k, v| {
            rows.push((k.to_vec(), v.to_vec()));
            ControlFlow::Continue(())
        },
        &mut gone,
    );
    gone.into_iter().for_each(|g| e.note_gone(t, view, g));
    assert!(got.is_some() || rows.is_empty(), "rows of a scan refused");
    got?.has().expect(NO_FILES);
    Some(rows)
}

/// A read beside others answers what the read alone does, and nothing exactly where that has
/// more to do: it waits. One that SSI tracks is not asked beside others here: taking its view
/// would be the operation that a doomed transaction fails at.
pub fn agrees<T: PartialEq + Debug>(shared: Option<T>, alone: &Step<T>, tracked: bool) {
    match alone {
        Step::Done(a) if !tracked => assert_eq!(shared.as_ref(), Some(a)),
        _ => assert_eq!(shared, None),
    }
}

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
            tracked: Vec::new(),
            begun: Vec::new(),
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
        self.begin_opts(BeginOptions::new(iso))
    }

    pub fn begin_opts(&mut self, opts: BeginOptions) -> TxnId {
        self.tick();
        let serializable = opts.isolation == Isolation::Serializable;
        let t = self.e.begin(opts);
        self.tracked.extend(serializable.then_some(t));
        self.begun.push(t);
        t
    }

    pub fn try_read(&mut self, t: TxnId, k: &[u8]) -> Result<Step<Option<Vec<u8>>>, TxnError> {
        self.tick();
        let tracked = self.tracked.contains(&t);
        let shared = (!tracked).then(|| shared_read(&mut self.e, t, k)).flatten();
        let read = match self.e.read(t, k)? {
            Step::Done(v) => Step::Done(v.has().expect(NO_FILES).map(<[u8]>::to_vec)),
            Step::Wait(w) => Step::Wait(w),
        };
        agrees(shared, &read, tracked);
        Ok(read)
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
        let tracked = self.tracked.contains(&t);
        let shared = (!tracked).then(|| shared_scan(&mut self.e, t)).flatten();
        let mut rows = Vec::new();
        let step = self.e.scan(t, Bound::Unbounded, Bound::Unbounded, |k, v| {
            rows.push((
                String::from_utf8(k.to_vec()).unwrap(),
                String::from_utf8(v.to_vec()).unwrap(),
            ));
            ControlFlow::Continue(())
        })?;
        let scan = match step {
            Step::Done(m) => {
                m.has().expect(NO_FILES);
                Step::Done(rows)
            }
            Step::Wait(w) => Step::Wait(w),
        };
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        let shared = shared.map(|r| r.into_iter().map(|(k, v)| (text(k), text(v))).collect());
        agrees(shared, &scan, tracked);
        Ok(scan)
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
