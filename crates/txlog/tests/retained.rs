//! How much of the log is kept for a member that is away.

mod common;

use common::several::{lead, route};
use common::solo::{G, Rec};

/// AC-43: a member that is away holds the log for as long as what it lacks is within the bound, to the
/// byte, and no longer; nor does one that lacks what is gone already.
#[test]
fn the_log_waits_for_a_member_up_to_the_bound() {
    // What two windows take, of which the member lacks one, then both.
    let all = [1, 2, 3];
    let run = |retained: usize| {
        let mut ns: Vec<_> = (1..=3)
            .map(|id| (common::solo::keeping(id, &all, retained), Rec::default()))
            .collect();
        let l = lead(&mut ns, &[]);
        let away = [(l + 1) % 3];
        let had = ns[l].0.raft(G).unwrap().last_index();
        let mut held = Vec::new();
        for _ in 0..2 {
            let (n, h) = &mut ns[l];
            n.submit(h, G, 10, &[7; 100]).unwrap();
            n.close_windows(h);
            route(&mut ns, &away);
            let n = &ns[l].0;
            let needed = n.applied(G).unwrap() + 1;
            assert_eq!(needed, n.raft(G).unwrap().last_index() + 1);
            let lacks = n.raft(G).unwrap().bytes(had + 1, needed - 1);
            held.push((lacks, n.purge_below(G, needed).unwrap() == needed));
            // What is needed anyway is not held for it.
            let before = n.raft(G).unwrap().bytes(had + 1, needed - 2);
            let below = n.purge_below(G, needed - 1);
            assert_eq!(
                below == Some(needed - 1),
                before > retained || needed == had + 2
            );
        }
        // One that lacks nothing of what is gone is waited for.
        let (n, h) = &mut ns[l];
        n.purge(h, G, had);
        let n = &ns[l].0;
        assert_eq!(n.raft(G).unwrap().first_index(), had + 1);
        let needed = n.applied(G).unwrap() + 1;
        assert_eq!(n.purge_below(G, needed).unwrap() == needed, held[1].1);
        // Purged beyond it, the log is kept for it no more, however little is left.
        let (n, h) = &mut ns[l];
        n.purge(h, G, had + 1);
        let needed = n.applied(G).unwrap() + 1;
        assert_eq!(n.purge_below(G, needed), Some(needed));
        held
    };
    let held = run(usize::MAX);
    let ((one, a), (two, b)) = (held[0], held[1]);
    assert!(0 < one && one < two && !a && !b, "{held:?}");
    for (retained, gone) in [
        (one - 1, [true, true]),
        (one, [false, true]),
        (two - 1, [false, true]),
        (two, [false, false]),
    ] {
        assert_eq!(
            run(retained).iter().map(|h| h.1).collect::<Vec<_>>(),
            gone,
            "{retained}"
        );
    }
}
