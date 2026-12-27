//! What becomes of a leader's open window when it leads no more.

mod common;

use common::several::{lead, route};
use common::solo::{G, Rec, node};
use pscale_raft::{ProposeError, Role};
use pscale_txlog::Dropped;

#[test]
fn an_open_window_is_dropped_when_its_leader_steps_down() {
    let mut ns: Vec<_> = (1..=3)
        .map(|id| (node(id, &[1, 2, 3]), Rec::default()))
        .collect();
    let old = lead(&mut ns, &[]);
    let (n, h) = &mut ns[old];
    n.submit(h, G, 10, b"open").unwrap();
    let new = lead(&mut ns, &[old]);
    for _ in 0..50 {
        for (n, h) in ns.iter_mut() {
            n.tick(h);
        }
        route(&mut ns, &[]);
    }
    let (n, h) = &mut ns[old];
    assert_ne!(n.raft(G).unwrap().role(), Role::Leader);
    let _ = new;
    assert!(
        matches!(
            h.dropped[..],
            [(0, Dropped::Propose(ProposeError::NotLeader(_)))]
        ),
        "{:?}",
        h.dropped
    );
    // Nothing of it is ever proposed or applied anywhere.
    assert!(h.proposed.is_empty());
    assert!(
        ns.iter()
            .all(|(_, h)| h.applied.iter().all(|r| &r.3[..] != b"open"))
    );
}

/// A leader that steps down by itself, in the term that it led, and leads again later.
#[test]
fn a_window_does_not_outlive_its_leader_s_own_step_down() {
    let mut ns: Vec<_> = (1..=3)
        .map(|id| (node(id, &[1, 2, 3]), Rec::default()))
        .collect();
    let old = lead(&mut ns, &[]);
    let (n, h) = &mut ns[old];
    assert_eq!(n.submit(h, G, 10, b"open"), Ok((0, 0)));
    let term = n.raft(G).unwrap().term();
    while n.raft(G).unwrap().role() == Role::Leader {
        n.tick(h);
    }
    assert_eq!(n.raft(G).unwrap().term(), term);
    assert!(matches!(h.dropped[..], [(0, Dropped::Propose(_))]));
    h.sent.clear();
    // The others have long not heard of it, and only it asks for votes.
    for (n, h) in ns.iter_mut() {
        (0..106).for_each(|_| n.tick(h));
        h.sent.clear();
    }
    let mut again = Ok((0, 0));
    for _ in 0..1_000 {
        let (n, h) = &mut ns[old];
        n.tick(h);
        again = n.submit(h, G, 10, b"again");
        if again.is_ok() {
            break;
        }
        route(&mut ns, &[]);
    }
    // The next window has a number of its own.
    assert_eq!(again, Ok((1, 0)));
    let (n, h) = &mut ns[old];
    assert!(n.raft(G).unwrap().term() > term);
    n.close_windows(h);
    assert!(matches!(h.proposed[..], [(1, ..)]), "{:?}", h.proposed);
}
