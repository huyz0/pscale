//! The consensus core's hot paths, per entry: the leader's work (propose, its own persistence,
//! three acknowledgements, commit) in a six-voter group, and a follower's handling of one
//! append. Reports time (criterion); allocations per entry are measured and asserted against
//! a budget (the follower's counts the received message's slice, which the bench builds). An
//! entry is a group-commit window, so per commit these divide by the window's
//! commits.

use std::alloc::System;
use std::hint::black_box;

use bytes::Bytes;
use criterion::{Criterion, criterion_group, criterion_main};
use pscale_raft::{Body, Config, Membership, Message, Raft, Role};
use pscale_sim::Entropy;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// A window's payload: 64 KiB of sealed records.
fn payload() -> Bytes {
    Bytes::from(vec![7u8; 64 << 10])
}

/// A leader of six voters, elected by hand: its votes are delivered as messages.
fn leader() -> Raft {
    let m = Membership::new(1..=6);
    let mut r = Raft::new(Config::new(1, 1), m, 0, Entropy::new(1)).unwrap();
    for _ in 0..300 {
        r.tick();
    }
    let rd = r.ready();
    // Pre-vote granted by three peers, then the vote.
    let t = r.term() + 1;
    for p in 2..=4 {
        r.step(msg(p, t, Body::PreVoteResp { granted: true }));
    }
    let rd2 = r.ready();
    black_box((rd, rd2));
    let t = r.term();
    for p in 2..=4 {
        r.step(msg(p, t, Body::VoteResp { granted: true }));
    }
    assert_eq!(r.role(), Role::Leader);
    let rd = r.ready();
    if let Some((t, i)) = rd.last_entry() {
        r.persisted(t, i);
    }
    // Every follower matched at the noop.
    let last = r.last_index();
    for p in 2..=6 {
        r.step(msg(
            p,
            r.term(),
            Body::AppendResp {
                reject: false,
                index: last,
                ctx: 0,
            },
        ));
    }
    black_box(r.ready());
    r
}

fn msg(from: u64, term: u64, body: Body) -> Message {
    Message {
        from,
        to: 1,
        term,
        epoch: 0,
        body,
    }
}

fn per_op(label: &str, budget: usize, mut f: impl FnMut()) {
    // Warm up: recycled buffers reach their working size first.
    for _ in 0..16 {
        f();
    }
    let region = Region::new(GLOBAL);
    for _ in 0..1_000 {
        f();
    }
    let n = region.change().allocations;
    assert!(
        n <= budget * 1_000,
        "{label}: {} allocations per 1,000 entries, budget {budget} per entry",
        n
    );
}

fn bench(c: &mut Criterion) {
    let data = payload();
    let mut l = leader();
    let mut leader_entry = || {
        let (t, i) = l.propose(data.clone()).unwrap();
        let rd = l.ready();
        black_box(&rd);
        l.recycle(rd);
        l.persisted(t, i);
        for p in 2..=4 {
            l.step(msg(
                p,
                t,
                Body::AppendResp {
                    reject: false,
                    index: i,
                    ctx: 0,
                },
            ));
        }
        let rd = l.ready();
        assert_eq!(rd.committed.last().map(|e| e.index), Some(i));
        black_box(&rd);
        l.recycle(rd);
        l.purge(i);
    };
    per_op("raft/propose_commit", 2, &mut leader_entry);
    c.bench_function("raft/propose_commit", |b| b.iter(&mut leader_entry));

    let m = Membership::new(1..=6);
    let mut f = Raft::new(Config::new(2, 1), m, 0, Entropy::new(2)).unwrap();
    let mut i = 0u64;
    let mut follower_append = || {
        i += 1;
        let e = pscale_raft::Entry {
            term: 1,
            index: i,
            kind: pscale_raft::EntryKind::Normal,
            data: data.clone(),
        };
        f.step(Message {
            from: 1,
            to: 2,
            term: 1,
            epoch: 0,
            body: Body::Append {
                prev_index: i - 1,
                prev_term: if i == 1 { 0 } else { 1 },
                entries: std::sync::Arc::from([e]),
                commit: i - 1,
                ctx: 0,
            },
        });
        let rd = f.ready();
        f.persisted(1, i);
        black_box(&rd);
        f.recycle(rd);
        f.purge(i - 1);
    };
    per_op("raft/follower_append", 1, &mut follower_append);
    c.bench_function("raft/follower_append", |b| b.iter(&mut follower_append));
}

criterion_group!(benches, bench);
criterion_main!(benches);
