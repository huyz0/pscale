//! The engine in the deterministic simulator: clients on their own nodes
//! run random transactions against one leader over the profile's network,
//! commits wait for the simulated disk, and the leader fails over once per
//! run. The oracle is the history checker in `common/dsg.rs` plus the
//! durable log: no acknowledged commit is lost, and committed histories
//! show none of the anomalies the level forbids.

#[path = "../common/mod.rs"]
mod common;
mod scenario;

use std::collections::BTreeMap;

use common::dsg::{Graph, Observed};
use pscale_txn::Isolation;
use scenario::{CLIENTS, run};

fn check(iso: Isolation, seeds: std::ops::Range<u64>) -> (usize, usize, usize) {
    let (mut commits, mut aborts, mut cycles) = (0, 0, 0);
    for seed in seeds {
        let r = run(seed, iso);
        commits += r.commits;
        aborts += r.aborted_40001;
        // No acknowledged commit lost. The harness acks only after the log
        // holds a record, so the first check guards the harness itself; the
        // real one is the second: the engine's state after every failover and
        // replay ends at the last value the log orders for each key.
        let logged: Vec<u64> = r.order.values().flatten().copied().collect();
        for v in &r.acked_writes {
            assert!(logged.contains(v), "seed {seed}: acked write {v:#x} lost");
        }
        for (k, vs) in &r.order {
            assert_eq!(r.final_values.get(k), vs.last(), "seed {seed}: key {k}");
        }
        let g = Graph::build(&r.committed, &r.order);
        assert_eq!(g.g1(), None, "seed {seed} {iso:?}: G1");
        if iso >= Isolation::RepeatableRead {
            assert_eq!(g.g_single(), None, "seed {seed} {iso:?}: G-single");
        }
        if g.any_cycle().is_some() {
            cycles += 1;
        }
        if iso == Isolation::Serializable {
            assert_eq!(
                g.any_cycle(),
                None,
                "seed {seed}: SERIALIZABLE history has a cycle"
            );
        }
    }
    (commits, aborts, cycles)
}

/// Seed 20 found a lost dangerous structure: T3 dropped from the graph
/// while a committed pivot could still gain readers.
#[test]
fn seed_20_regression() {
    check(Isolation::Serializable, 20..21);
}

#[test]
#[ignore = "a long sweep, run by hand: cargo test -p pscale-txn --test simulation -- --ignored"]
fn serializable_sweep_of_2000_seeds() {
    check(Isolation::Serializable, 0..2_000);
    check(Isolation::RepeatableRead, 0..2_000);
}

#[test]
fn serializable_histories_have_no_cycle_across_seeds() {
    let (commits, aborts, _) = check(Isolation::Serializable, 0..100);
    assert!(
        commits > 100 * CLIENTS * 10,
        "most transactions commit: {commits}"
    );
    assert!(aborts > 0, "the workload conflicts enough to need SSI");
}

#[test]
fn repeatable_read_histories_have_no_g_single_but_do_show_write_skew() {
    let (_, _, cycles) = check(Isolation::RepeatableRead, 0..100);
    assert!(
        cycles > 0,
        "the checker sees write skew at REPEATABLE READ, so it can fail"
    );
}

#[test]
fn read_committed_histories_have_no_g1() {
    check(Isolation::ReadCommitted, 0..100);
}

#[test]
fn one_seed_reproduces_exactly() {
    let a = run(7, Isolation::Serializable);
    let b = run(7, Isolation::Serializable);
    assert_eq!(a.order, b.order);
    assert_eq!(a.commits, b.commits);
}

#[test]
fn the_checker_catches_each_anomaly() {
    let order: BTreeMap<u8, Vec<u64>> = [(0, vec![1, 2]), (1, vec![3, 4])].into();
    // G1a: a read of a value nobody committed.
    let g = Graph::build(
        &[Observed {
            reads: vec![(0, Some(99))],
            writes: vec![],
            own: None,
            born: Vec::new(),
        }],
        &order,
    );
    assert!(g.g1().is_some());
    // G-single: t0 reads key 0 before t1's write but sees t1's write of key 1.
    let t0 = Observed {
        reads: vec![(0, Some(1)), (1, Some(4))],
        writes: vec![],
        own: None,
        born: Vec::new(),
    };
    let t1 = Observed {
        reads: vec![],
        writes: vec![(0, 2), (1, 4)],
        own: None,
        born: Vec::new(),
    };
    let w = Observed {
        reads: vec![],
        writes: vec![(0, 1), (1, 3)],
        own: None,
        born: Vec::new(),
    };
    let g = Graph::build(&[t0, t1, w], &order);
    assert!(g.g_single().is_some());
    assert!(g.g1().is_none());
    // Write skew: each reads the other's key before its write.
    let a = Observed {
        reads: vec![(1, Some(3))],
        writes: vec![(0, 2)],
        own: None,
        born: Vec::new(),
    };
    let b = Observed {
        reads: vec![(0, Some(1))],
        writes: vec![(1, 4)],
        own: None,
        born: Vec::new(),
    };
    let g = Graph::build(
        &[
            a,
            b,
            Observed {
                reads: vec![],
                writes: vec![(0, 1), (1, 3)],
                own: None,
                born: Vec::new(),
            },
        ],
        &order,
    );
    assert!(g.g_single().is_none());
    assert!(g.any_cycle().is_some());
    // G0: write cycle.
    let a = Observed {
        reads: vec![],
        writes: vec![(0, 1), (1, 4)],
        own: None,
        born: Vec::new(),
    };
    let b = Observed {
        reads: vec![],
        writes: vec![(0, 2), (1, 3)],
        own: None,
        born: Vec::new(),
    };
    assert!(Graph::build(&[a, b], &order).g1().is_some());
}

/// One deletes a row, another who does not see that inserts it anew: no dependency between the
/// two, but whoever read the old row precedes both.
#[test]
fn a_row_born_again_depends_on_no_delete_but_its_readers_precede_it() {
    let order: BTreeMap<u8, Vec<u64>> = [(0, vec![1, 2, 3]), (1, vec![4, 5])].into();
    let txn = |reads: &[(u8, u64)], writes: &[(u8, u64)], born: &[u8]| Observed {
        reads: reads.iter().map(|&(k, v)| (k, Some(v))).collect(),
        writes: writes.to_vec(),
        own: None,
        born: born.to_vec(),
    };
    let first = txn(&[], &[(0, 1), (1, 4)], &[]);
    let both = txn(&[], &[(0, 2), (1, 5)], &[]);
    let inserter = |born: &[u8]| txn(&[(1, 4)], &[(0, 3)], born);
    let g = Graph::build(&[first.clone(), both.clone(), inserter(&[0])], &order);
    assert!(g.any_cycle().is_none());
    let g = Graph::build(&[first.clone(), both, inserter(&[])], &order);
    assert!(g.g_single().is_some());
    // Write skew: it reads key 1 and inserts key 0, the reader of the old key 0 writes key 1.
    let deleter = txn(&[], &[(0, 2)], &[]);
    let reader = txn(&[(0, 1)], &[(1, 5)], &[]);
    let g = Graph::build(&[first, deleter, inserter(&[0]), reader], &order);
    assert!(g.any_cycle().is_some());
}
