//! A commit over two groups through the real log of each, both one-voter groups led here: the work
//! their leaders do for it, two records a group (prepare and outcome) and the messages between
//! them. Windows of 100 transactions, each of which writes a 100-byte row in either group. Reports
//! time (criterion). With
//! `PSCALE_SPREAD_LOOP=<windows>` it runs that many windows and exits, for an instruction count
//! under callgrind (`scripts/twophase-vs-pg.sh`); `PSCALE_SPREAD_TXNS` sets how many a window has,
//! and `PSCALE_SPREAD_LEVEL=serializable` has each read the rows first, at that level;
//! `beside` has another do so before each window.
//!
//! `txn_serial` is a scan of 100,000 rows at SERIALIZABLE, and the commit of the transaction that made it
//! (AC-67 of the spec for SERIALIZABLE across groups).

mod leader;

use std::hint::black_box;
use std::ops::Bound::{Excluded, Included};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use leader::Leader;
use pscale_clock::Bounds;
use pscale_sim::SimTime;
use pscale_txn::{BeginOptions, Branch, Commit, Isolation, Step, TxnId, TxnName};

/// The database whose rows are written.
const DB: u64 = pscale_txn::SPREAD | 11;

const TXNS: usize = 100;

fn key(i: u64) -> [u8; 16] {
    let mut key = [0u8; 16];
    key[..8].copy_from_slice(&DB.to_be_bytes());
    key[8..].copy_from_slice(&i.to_be_bytes());
    key
}

struct Pair {
    level: Isolation,
    of: [Leader; 2],
    now: u64,
    number: u64,
}

impl Pair {
    fn new(level: Isolation) -> Self {
        let of = [Leader::of(1), Leader::of(2)];
        let mut p = Self {
            level,
            of,
            now: 0,
            number: 0,
        };
        p.pass(1);
        p
    }

    /// `micros` go by, on clocks that are right to the microsecond.
    fn pass(&mut self, micros: u64) {
        self.now += micros * 1_000;
        let at = Bounds::around(SimTime::from_nanos(self.now), Duration::from_micros(1));
        for l in &mut self.of {
            l.replica.advance_within(at);
        }
    }

    /// Each leader makes its window durable, goes on with it, and the messages go across.
    fn turn(&mut self) {
        for l in &mut self.of {
            let mut h = l.replica.host(&mut l.sink);
            l.node.close_windows(&mut h);
            l.drain();
            l.replica.pursue(&mut l.node, &mut l.sink);
        }
        for i in 0..2 {
            for m in self.of[i].replica.take_messages() {
                let to = &mut self.of[1 - i];
                to.replica.receive_message(m, &mut to.node, &mut to.sink);
            }
        }
    }

    /// Begins `txns`, and asks for the commit of each.
    fn begin(&mut self, txns: usize, value: &[u8]) {
        for _ in 0..txns {
            self.number += 1;
            let name = TxnName {
                node: 1,
                start: 1,
                number: self.number,
            };
            let key = key(self.number % 10_000);
            let opts = BeginOptions {
                spread: Some(DB),
                ..BeginOptions::new(self.level)
            };
            let parts: [Branch; 2] = [0, 1].map(|i| {
                let l = &mut self.of[i];
                let (id, b) = l.replica.begin_part(name, opts).expect("serving");
                let e = l.replica.engine().expect("serving");
                if self.level == Isolation::Serializable {
                    black_box(e.read(id, &key).expect("serving"));
                }
                assert_eq!(e.write(id, &key, Some(value), false), Ok(Step::Done(())));
                b
            });
            let l = &mut self.of[0];
            let others = vec![(parts[1], 0)];
            let c = (l.replica).commit_with(parts[0].id, DB, others, &mut l.node, &mut l.sink);
            assert_eq!(c, Ok(true));
        }
    }

    /// A transaction at SERIALIZABLE reads two rows' range in each group and goes away.
    fn look(&mut self) {
        for l in &mut self.of {
            let e = l.replica.engine().expect("serving");
            let id = e.begin(BeginOptions {
                spread: Some(DB),
                ..BeginOptions::new(Isolation::Serializable)
            });
            let (from, to) = (key(0), key(2));
            let r = e.scan(id, Included(&from), Excluded(&to), |_, _| {
                ControlFlow::Continue(())
            });
            assert!(r.is_ok() && e.rollback(id).is_ok());
        }
    }

    /// Commits `txns`, and goes on until every group has let go of all.
    #[inline(never)]
    fn window(&mut self, txns: usize, value: &[u8]) {
        self.begin(txns, value);
        let mut acked = 0;
        for _ in 0..7 {
            self.pass(100);
            self.turn();
            acked += self.of[0].replica.take_acked().count();
        }
        assert_eq!(acked, txns, "all acknowledged");
        for (group, l) in (1..).zip(&mut self.of) {
            assert_eq!(black_box(l.replica.engine().expect("serving").open()), 0);
            assert_eq!(l.replica.kept_outcomes().count(), 0, "all told");
            let commit = l.node.raft(group).unwrap().commit();
            let mut h = l.replica.host(&mut l.sink);
            l.node.purge(&mut h, group, commit);
            l.drain();
        }
    }
}

/// Rows that a transaction scans.
const SCANNED: u64 = 100_000;
/// Those behind them that others change meanwhile.
const CHANGED: u64 = 1_000;

/// One leader, with the rows.
struct Scans(Pair);

impl Scans {
    fn new() -> Self {
        let mut s = Self(Pair::new(Isolation::Serializable));
        s.write(0..SCANNED + 10);
        s
    }

    /// Writes some rows, and waits until all know of it.
    fn write(&mut self, rows: std::ops::Range<u64>) {
        let id = self.begin(Isolation::ReadCommitted);
        let l = &mut self.0.of[0];
        let e = l.replica.engine().expect("serving");
        for i in rows {
            let done = e.write(id, &key(i), Some(&[1; 100]), false);
            assert_eq!(done, Ok(Step::Done(())));
        }
        self.commit(id);
    }

    fn begin(&mut self, level: Isolation) -> TxnId {
        let opts = BeginOptions {
            spread: Some(DB),
            ..BeginOptions::new(level)
        };
        let e = self.0.of[0].replica.engine().expect("serving");
        let id = e.begin(opts);
        e.view(id).expect("begun");
        id
    }

    /// Commits `id`: how long that takes until its record is with the log.
    fn commit(&mut self, id: TxnId) -> Duration {
        let l = &mut self.0.of[0];
        let since = Instant::now();
        let c = l.replica.commit(id, &mut l.node, &mut l.sink);
        let took = since.elapsed();
        assert!(matches!(c, Ok(Commit::Pending(_))), "{c:?}");
        for _ in 0..3 {
            self.0.pass(100);
            self.0.turn();
        }
        took
    }

    /// A transaction that scans the rows and writes one, while others change rows elsewhere: how long
    /// the scan and the commit take.
    fn run(&mut self) -> [Duration; 2] {
        let id = self.begin(Isolation::Serializable);
        let since = Instant::now();
        let (from, to) = (key(0), key(SCANNED));
        let mut n = 0;
        let e = self.0.of[0].replica.engine().expect("serving");
        let r = e.scan(id, Included(&from), Excluded(&to), |k, v| {
            black_box((k, v));
            n += 1;
            ControlFlow::Continue(())
        });
        assert!(r.is_ok());
        let scan = since.elapsed();
        assert_eq!(n, SCANNED);
        self.write(SCANNED + 10..SCANNED + 10 + CHANGED);
        let e = self.0.of[0].replica.engine().expect("serving");
        let done = e.write(id, &key(SCANNED + 1), Some(&[2; 100]), false);
        assert_eq!(done, Ok(Step::Done(())));
        [scan, self.commit(id)]
    }
}

fn bench_scans(c: &mut Criterion) {
    if std::env::var_os("PSCALE_SPREAD_LOOP").is_some() {
        return;
    }
    let mut s = Scans::new();
    for (i, what) in ["scan", "commit_after"].into_iter().enumerate() {
        c.bench_function(&format!("txn_serial/{what}/{SCANNED}"), |b| {
            b.iter_custom(|n| (0..n).map(|_| s.run()[i]).sum());
        });
    }
}

fn bench(c: &mut Criterion) {
    let value = [7u8; 100];
    let env = |v| std::env::var(v).ok().and_then(|v| v.parse().ok());
    let level = match std::env::var("PSCALE_SPREAD_LEVEL").as_deref() {
        Ok("serializable") => Isolation::Serializable,
        _ => Isolation::ReadCommitted,
    };
    let mut p = Pair::new(level);
    if let Some(n) = env("PSCALE_SPREAD_LOOP") {
        let txns = env("PSCALE_SPREAD_TXNS").unwrap_or(TXNS);
        for _ in 0..n {
            if std::env::var("PSCALE_SPREAD_LEVEL").as_deref() == Ok("beside") {
                p.look();
            }
            p.window(txns, &value);
        }
        return;
    }
    let mut g = c.benchmark_group("txn_spread");
    for txns in [1, TXNS, 1_000] {
        g.throughput(Throughput::Elements(txns as u64));
        let id = BenchmarkId::new("commit_window", txns);
        g.bench_function(id, |b| b.iter(|| p.window(txns, &value)));
    }
    g.bench_function("commit_window_serializable/100", |b| {
        let mut p = Pair::new(Isolation::Serializable);
        b.iter(|| p.window(TXNS, &value));
    });
    g.finish();
    // What each step costs a leader while a thousand wait for the other group.
    p.begin(1_000, &value);
    p.turn();
    let l = &mut p.of[0];
    l.replica.pursue(&mut l.node, &mut l.sink);
    c.bench_function("txn_spread/step_with_1000_waiting", |b| {
        b.iter(|| l.replica.pursue(&mut l.node, &mut l.sink));
    });
    // The look at all of them, ten times a second; each fifth sends its questions again.
    c.bench_function("txn_spread/look_at_1000_waiting", |b| {
        b.iter(|| {
            p.pass(100_000);
            let l = &mut p.of[0];
            l.replica.pursue(&mut l.node, &mut l.sink);
            black_box(l.replica.take_messages());
        });
    });
}

criterion_group!(benches, bench, bench_scans);
criterion_main!(benches);
