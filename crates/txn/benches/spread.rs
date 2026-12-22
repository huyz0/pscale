//! A commit over two groups through the real log of each, both one-voter groups led here: the work
//! their leaders do for it, two records a group (prepare and outcome) and the messages between
//! them. Windows of 100 transactions, each of which writes a 100-byte row in either group. Reports
//! time (criterion). With
//! `PSCALE_SPREAD_LOOP=<windows>` it runs that many windows and exits, for an instruction count
//! under callgrind (`scripts/twophase-vs-pg.sh`); `PSCALE_SPREAD_TXNS` sets how many a window has.

mod leader;

use std::hint::black_box;
use std::time::Duration;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use leader::{DB, Leader};
use pscale_clock::Bounds;
use pscale_sim::SimTime;
use pscale_txn::{BeginOptions, Branch, Isolation, Step, TxnName};

const TXNS: usize = 100;

struct Pair {
    of: [Leader; 2],
    now: u64,
    number: u64,
}

impl Pair {
    fn new() -> Self {
        let mut of = [Leader::of(1), Leader::of(2)];
        for l in &mut of {
            l.replica.set_spread(DB, true);
        }
        let mut p = Self {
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
            let mut key = [0u8; 16];
            key[..8].copy_from_slice(&DB.to_be_bytes());
            key[8..].copy_from_slice(&(self.number % 10_000).to_be_bytes());
            let opts = BeginOptions::new(Isolation::ReadCommitted);
            let parts: [Branch; 2] = [0, 1].map(|i| {
                let l = &mut self.of[i];
                let (id, b) = l.replica.begin_part(name, opts).expect("serving");
                let e = l.replica.engine().expect("serving");
                assert_eq!(e.write(id, &key, Some(value), false), Ok(Step::Done(())));
                b
            });
            let l = &mut self.of[0];
            let others = vec![parts[1]];
            let c = (l.replica).commit_with(parts[0].id, DB, others, &mut l.node, &mut l.sink);
            assert_eq!(c, Ok(true));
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

fn bench(c: &mut Criterion) {
    let value = [7u8; 100];
    let mut p = Pair::new();
    let env = |v| std::env::var(v).ok().and_then(|v| v.parse().ok());
    if let Some(n) = env("PSCALE_SPREAD_LOOP") {
        let txns = env("PSCALE_SPREAD_TXNS").unwrap_or(TXNS);
        for _ in 0..n {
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

criterion_group!(benches, bench);
criterion_main!(benches);
