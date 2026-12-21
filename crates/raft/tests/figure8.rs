//! AC-1's planted failure, scripted: the Raft paper's figure 8. A leader that commits an entry
//! of an earlier term by counting copies lets a later leader overwrite it. With the
//! current-term rule the same script commits nothing it later loses.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, Message, NodeId, Role};

fn isolate(c: &mut Cluster, n: NodeId) {
    for x in 1..=5 {
        if x != n {
            c.cut.insert((n, x));
            c.cut.insert((x, n));
        }
    }
}

fn join(c: &mut Cluster, a: NodeId, b: NodeId) {
    c.cut.remove(&(a, b));
    c.cut.remove(&(b, a));
}

/// Delivers one message at a time, making every write durable, until `stop` or quiet.
fn pump(c: &mut Cluster, stop: impl Fn(&Cluster) -> bool) -> bool {
    for _ in 0..10_000 {
        c.flush_ready();
        if stop(c) {
            return true;
        }
        let mut wrote = false;
        for id in 1..=5 {
            wrote |= c.durable(id);
        }
        c.flush_ready();
        if stop(c) {
            return true;
        }
        if c.net.is_empty() {
            if !wrote {
                return false;
            }
            continue;
        }
        c.deliver(0);
    }
    false
}

fn campaign(c: &mut Cluster, n: NodeId) {
    for _ in 0..5 {
        let term = c.raft(n).term();
        c.raft_mut(n).step(Message {
            from: n,
            to: n,
            term,
            epoch: 0,
            body: Body::TimeoutNow,
        });
        if pump(c, |c| c.raft(n).role() == Role::Leader) {
            return;
        }
    }
    panic!("{n} did not win");
}

/// Runs the figure-8 schedule; panics (in the harness's oracle) if a commit is lost.
fn figure_8(cfg: fn(u64) -> pscale_raft::Config) {
    let mut c = Cluster::with_cfg(5, 7, Faults::none(), cfg);
    let a = c.elect();
    let others: Vec<NodeId> = (1..=5).filter(|&n| n != a).collect();
    let (b, x, y, z) = (others[0], others[1], others[2], others[3]);
    // 1. A's entry e reaches B only.
    isolate(&mut c, a);
    join(&mut c, a, b);
    let (_, k) = c.raft_mut(a).propose(Bytes::from_static(b"e")).unwrap();
    pump(&mut c, |_| false);
    assert_eq!(c.raft(b).term_at(k), c.raft(a).term_at(k));
    // 2. X wins with Y and Z, appends its own entry at k, and is cut off before sending it.
    isolate(&mut c, a);
    isolate(&mut c, b);
    campaign(&mut c, x);
    isolate(&mut c, x);
    c.net.retain(|m| m.from != x);
    assert!(c.raft(x).last_index() >= k);
    // 3. A returns and wins with B, Y, Z; the copy of e that reaches Y makes three of five.
    for n in [b, y] {
        join(&mut c, a, n);
    }
    campaign(&mut c, a);
    assert!(pump(&mut c, |c| c.raft(a).matched(y) >= Some(k)));
    isolate(&mut c, a);
    c.net.retain(|m| m.from != a);
    // 4. X returns to Y and Z and wins: its log ends in a later term than theirs.
    isolate(&mut c, b);
    join(&mut c, x, y);
    join(&mut c, x, z);
    join(&mut c, y, z);
    assert_eq!(
        c.raft(y).last_index(),
        k,
        "Y holds e and nothing of A's term"
    );
    campaign(&mut c, x);
    pump(&mut c, |_| false);
    let _ = c.raft_mut(x).propose(Bytes::from_static(b"x"));
    pump(&mut c, |_| false);
    c.check();
    assert_eq!(
        c.raft(x).role(),
        Role::Leader,
        "the schedule ran to its end"
    );
    assert_ne!(
        c.raft(y).term_at(k),
        c.raft(b).term_at(k),
        "X overwrote e on Y"
    );
}

#[test]
fn figure_8_is_safe_with_the_current_term_rule() {
    figure_8(one_entry);
}

fn one_entry(id: u64) -> pscale_raft::Config {
    let mut c = common::default_cfg(id);
    c.max_append_bytes = 1;
    c
}

#[cfg(feature = "mutants")]
#[test]
fn committing_an_old_term_entry_by_count_loses_it() {
    fn cfg(id: u64) -> pscale_raft::Config {
        let mut c = one_entry(id);
        c.rules.current_term_commit = false;
        c
    }
    let r = std::panic::catch_unwind(|| figure_8(cfg));
    let msg = r.expect_err("figure 8 must lose the old-term commit");
    let text = msg.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(
        text.contains("two commits at") || text.contains("lacks acked"),
        "{text}"
    );
}
