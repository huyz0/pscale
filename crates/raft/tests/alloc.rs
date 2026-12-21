//! Allocations per entry on a one-voter leader's propose, persist and commit cycle, with each
//! ready handed back: the budget of the spec's performance section, held in a test so that
//! dropping the recycling shows.

use bytes::Bytes;
use pscale_raft::{Config, Membership, Raft, Role};
use pscale_sim::Entropy;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn cycle(r: &mut Raft, data: &Bytes) {
    let (t, i) = r.propose(data.clone()).unwrap();
    let rd = r.ready();
    r.recycle(rd);
    r.persisted(t, i);
    let rd = r.ready();
    assert_eq!(rd.committed.len(), 1);
    r.recycle(rd);
    r.purge(i);
}

#[test]
fn a_leader_cycle_allocates_nothing_once_warm() {
    let mut cfg = Config::new(1, 1);
    cfg.election_ticks = 20;
    cfg.heartbeat_ticks = 3;
    cfg.lease_ticks = 15;
    let mut r = Raft::new(cfg, Membership::new([1]), 0, Entropy::new(1)).unwrap();
    while r.role() != Role::Leader {
        r.tick();
        let rd = r.ready();
        if let Some((t, i)) = rd.last_entry() {
            r.persisted(t, i);
        }
        r.recycle(rd);
    }
    let data = Bytes::from_static(b"payload");
    for _ in 0..64 {
        cycle(&mut r, &data);
    }
    let reg = Region::new(GLOBAL);
    for _ in 0..1000 {
        cycle(&mut r, &data);
    }
    let allocs = reg.change().allocations;
    assert!(allocs <= 10, "{allocs} allocations over 1,000 entries");
}
