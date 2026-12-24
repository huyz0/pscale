//! Catching a follower up (AC-3): the follower's reject hint skips a conflicting term in one
//! answer, the leader backs off to it, and a commit reaches the followers without waiting
//! for a heartbeat.

mod common;

use bytes::Bytes;
use common::{Cluster, Faults};
use pscale_raft::{Body, Entry, EntryKind, HardState, Membership, Message, Raft};
use pscale_sim::Entropy;

fn entry(term: u64, index: u64) -> Entry {
    Entry {
        term,
        index,
        kind: EntryKind::Normal,
        data: Bytes::from_static(b"e"),
    }
}

/// A follower at term 3 holding terms [1, 1, 1, 2, 2, 2] with commit 1.
fn follower() -> Raft {
    let hs = HardState {
        term: 3,
        commit: 1,
        membership: Membership::new([1, 2, 3]),
        ..HardState::default()
    };
    let entries = [1, 1, 1, 2, 2, 2]
        .iter()
        .enumerate()
        .map(|(i, &t)| entry(t, i as u64 + 1))
        .collect();
    let mut r = Raft::restore(common::default_cfg(1), hs, 0, 0, entries, Entropy::new(1)).unwrap();
    let rd = r.ready();
    r.recycle(rd);
    r
}

/// The follower's answer to an empty append after (`prev_index`, `prev_term`).
fn answer(r: &mut Raft, prev_index: u64, prev_term: u64) -> (bool, u64) {
    r.step(Message {
        from: 2,
        to: 1,
        term: 3,
        epoch: 0,
        body: Body::Append {
            prev_index,
            prev_term,
            entries: Vec::new().into(),
            commit: 1,
            ctx: 1,
        },
    });
    let rd = r.ready();
    let a = rd
        .messages
        .iter()
        .chain(&rd.persisted_messages)
        .find_map(|m| match m.body {
            Body::AppendResp { reject, index, .. } => Some((reject, index)),
            _ => None,
        })
        .expect("an answer");
    r.recycle(rd);
    a
}

#[test]
fn a_reject_hint_skips_the_conflicting_term_and_stops_at_the_commit() {
    let mut r = follower();
    // Past its log: its last index.
    assert_eq!(answer(&mut r, 9, 3), (true, 6));
    // A conflict in term 2: back over all of term 2, to the last entry of term 1.
    assert_eq!(answer(&mut r, 6, 3), (true, 3));
    assert_eq!(answer(&mut r, 5, 3), (true, 3));
    // A conflict in term 1: back to the commit, never below it.
    assert_eq!(answer(&mut r, 3, 2), (true, 1));
    assert_eq!(answer(&mut r, 2, 2), (true, 1));
    // A match.
    assert_eq!(answer(&mut r, 4, 2), (false, 4));
}

#[test]
fn followers_learn_a_commit_without_waiting_for_a_heartbeat() {
    let mut c = Cluster::new(3, 21, Faults::none());
    let l = c.elect();
    c.quiesce();
    let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    c.quiesce();
    assert_eq!(c.raft(l).commit(), idx);
    for f in (1..=3).filter(|&n| n != l) {
        assert!(c.raft(f).commit() < idx, "follower {f} is told with a tick");
    }
    // The first tick tells them; a heartbeat is a few away.
    c.raft_mut(l).tick();
    c.quiesce();
    for f in (1..=3).filter(|&n| n != l) {
        assert_eq!(c.raft(f).commit(), idx, "follower {f} after one tick");
    }
    // Told once: the next tick has nothing to say.
    c.raft_mut(l).tick();
    assert_eq!(delivered(&mut c), 0);
}

/// Delivers everything until quiet and counts the messages.
fn delivered(c: &mut Cluster) -> usize {
    let mut n = 0;
    loop {
        c.flush_ready();
        for id in 1..=3 {
            while c.durable(id) {}
        }
        c.flush_ready();
        if c.net.is_empty() {
            return n;
        }
        // In order, as a connection delivers: `deliver` fills the gap with the last message.
        let first = c.net.remove(0);
        c.net.push(first);
        c.deliver(c.net.len() - 1);
        n += 1;
    }
}

#[test]
fn an_entry_costs_one_message_and_one_answer_a_follower() {
    let mut c = Cluster::new(3, 23, Faults::none());
    let l = c.elect();
    c.raft_mut(l).tick();
    c.quiesce();
    let mut idx = 0;
    // Eight on their way at once: no ack of one makes the leader ask after the others.
    for _ in 0..8 {
        (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
        c.flush_ready();
    }
    assert_eq!(delivered(&mut c), 8 * 2 * 2);
    assert_eq!(c.raft(l).commit(), idx);
    // The next entry tells the followers what is committed.
    c.raft_mut(l).propose(Bytes::from_static(b"y")).unwrap();
    assert_eq!(delivered(&mut c), 2 * 2);
    for f in (1..=3).filter(|&n| n != l) {
        assert_eq!(c.raft(f).commit(), idx);
    }
    // Then it rests: one tick tells of the last commit, and a heartbeat asks for nothing more.
    let ticks = 2 * common::default_cfg(1).heartbeat_ticks;
    let mut said = 0;
    for _ in 0..ticks {
        c.raft_mut(l).tick();
        said += delivered(&mut c);
    }
    assert_eq!(said, (1 + 2) * 2 * 2);
}

#[test]
fn a_follower_with_no_room_for_an_append_hears_of_the_commit_once_it_has() {
    let mut c = Cluster::with_cfg(3, 25, Faults::none(), |id| {
        let mut cfg = common::default_cfg(id);
        (cfg.max_inflight, cfg.heartbeat_ticks) = (1, 14);
        cfg
    });
    let l = c.elect();
    c.quiesce();
    let f = (1..=3).find(|&n| n != l).unwrap();
    // Until a heartbeat has just gone out: the next one is far.
    while c.net.is_empty() {
        c.raft_mut(l).tick();
        c.flush_ready();
    }
    c.quiesce();
    c.raft_mut(l).tick();
    c.quiesce();
    let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    c.flush_ready();
    let (late, now) = std::mem::take(&mut c.net)
        .into_iter()
        .partition(|m| m.to == f);
    c.net = now;
    c.quiesce();
    assert_eq!(c.raft(l).commit(), idx, "the other follower has it");
    // Its one append is still on the way.
    c.raft_mut(l).tick();
    c.quiesce();
    c.net = late;
    c.quiesce();
    assert!(c.raft(f).last_index() == idx && c.raft(f).commit() < idx);
    c.raft_mut(l).tick();
    c.quiesce();
    assert_eq!(c.raft(f).commit(), idx);
}

#[test]
fn only_an_answer_to_a_heartbeat_that_moves_nothing_tells_of_a_loss() {
    let mut c = Cluster::new(3, 26, Faults::none());
    let l = c.elect();
    c.raft_mut(l).tick();
    c.quiesce();
    let f = (1..=3).find(|&n| n != l).unwrap();
    let matched = c.raft(l).matched(f).unwrap();
    for _ in 0..3 {
        c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
    }
    c.flush_ready();
    c.net.clear();
    let term = c.raft(l).term();
    let mut answers = |index, ctx| {
        c.raft_mut(l).step(Message {
            from: f,
            to: l,
            term,
            epoch: 0,
            body: Body::AppendResp {
                reject: false,
                index,
                ctx,
            },
        });
        let rd = c.raft_mut(l).ready();
        rd.messages.iter().filter(|m| m.to == f).count()
    };
    let ctx = 1 << 40;
    assert_eq!(answers(matched, 0), 0, "one said twice");
    assert_eq!(answers(matched + 1, ctx), 0, "newer, and it moves");
    assert_eq!(answers(matched + 1, ctx + 1), 1, "it does not move");
}

#[test]
fn a_learner_of_a_quiet_group_catches_up_at_once() {
    let mut c = Cluster::new(4, 27, Faults::none());
    let l = c.elect();
    c.quiesce();
    let voters = c.raft(l).membership().voters.clone();
    c.raft_mut(l)
        .change_membership(voters, common::set(&[9]))
        .unwrap();
    let mut asked = 0;
    for _ in 0..200 {
        c.flush_ready();
        (1..=4).for_each(|n| while c.durable(n) {});
        c.flush_ready();
        asked += c.net.iter().filter(|m| m.to == 9).count();
        c.net.retain(|m| m.to != 9);
        if c.net.is_empty() {
            break;
        }
        c.deliver(0);
    }
    assert_eq!(asked, 1, "it is asked what it holds, before any tick");
}

#[test]
fn a_lost_last_append_is_sent_again_after_a_heartbeat() {
    // Lost to one follower the entry commits; lost to both nothing but the heartbeat can tell.
    for lost_to in [1, 2] {
        let mut c = Cluster::new(3, 24, Faults::none());
        let l = c.elect();
        c.raft_mut(l).tick();
        c.quiesce();
        let lost: Vec<u64> = (1..=3).filter(|&n| n != l).take(lost_to).collect();
        let (_, idx) = c.raft_mut(l).propose(Bytes::from_static(b"x")).unwrap();
        c.flush_ready();
        c.net.retain(|m| !lost.contains(&m.to));
        c.quiesce();
        assert_eq!(c.raft(l).commit() == idx, lost_to == 1);
        for _ in 0..common::default_cfg(1).heartbeat_ticks + 1 {
            c.raft_mut(l).tick();
            c.quiesce();
        }
        for n in 1..=3 {
            assert_eq!(c.raft(n).commit(), idx, "voter {n}, lost to {lost_to}");
        }
    }
}

/// Delivers everything until quiet, counting the rejects `from` sends `to` and the entries
/// `to` sends `from`.
fn quiesce_counting(c: &mut Cluster, from: u64, to: u64) -> (usize, usize) {
    let (mut rejects, mut sent) = (0, 0);
    for _ in 0..10_000 {
        c.flush_ready();
        for id in 1..=5 {
            while c.durable(id) {}
        }
        c.flush_ready();
        if c.net.is_empty() {
            return (rejects, sent);
        }
        let m = &c.net[0];
        if m.from == from && m.to == to && matches!(m.body, Body::AppendResp { reject: true, .. }) {
            rejects += 1;
        }
        if let Body::Append { entries, .. } = &m.body
            && (m.from, m.to) == (to, from)
        {
            sent += entries.len();
        }
        c.deliver(0);
    }
    panic!("no quiet");
}

#[test]
fn a_follower_with_a_long_conflicting_tail_catches_up_in_two_rejects() {
    let mut c = Cluster::new(5, 22, Faults::none());
    let a = c.elect();
    c.quiesce();
    let others: Vec<u64> = (1..=5).filter(|&n| n != a).collect();
    let (f, rest) = (others[0], &others[1..]);
    // The leader's uncommitted tail reaches only `f`.
    for &o in rest {
        c.cut.insert((a, o));
        c.cut.insert((o, a));
    }
    for _ in 0..30 {
        c.raft_mut(a).propose(Bytes::from_static(b"old")).unwrap();
    }
    c.quiesce();
    let tail = c.raft(f).last_index();
    assert!(tail >= 30 && c.raft(a).commit() < tail);
    // The leader dies; the other three elect one of them, which commits its own tail.
    c.crash(a);
    c.cut.clear();
    for &o in rest {
        c.cut.insert((f, o));
        c.cut.insert((o, f));
    }
    let b = loop {
        c.tick_all(1);
        if let Some(b) = c.leader()
            && b != a
            && b != f
            && c.raft(b).commit() >= c.raft(b).last_index()
        {
            break b;
        }
    };
    for _ in 0..40 {
        c.raft_mut(b).propose(Bytes::from_static(b"new")).unwrap();
    }
    c.quiesce();
    // A third leader, elected with that whole log, first probes `f` at its own end.
    c.crash(b);
    c.restart(b);
    let b = loop {
        c.tick_all(1);
        if let Some(x) = c.leader()
            && x != a
            && x != f
            && c.raft(x).term() > c.raft(b).term_at(2).unwrap()
            && c.raft(x).commit() >= c.raft(x).last_index()
        {
            break x;
        }
    };
    assert!(c.raft(b).last_index() > tail + 5);
    // Where the two logs last agree.
    let common = (1..=tail)
        .take_while(|&i| c.raft(f).term_at(i) == c.raft(b).term_at(i))
        .last()
        .unwrap_or(0);
    // `f` returns: one reject skips its whole old term, one more finds the match.
    c.cut.clear();
    c.raft_mut(b).propose(Bytes::from_static(b"poke")).unwrap();
    let (mut rejects, mut sent) = (0, 0);
    for _ in 0..10 {
        // The leader's heartbeats probe the returned follower.
        c.raft_mut(b).tick();
        let (r, s) = quiesce_counting(&mut c, f, b);
        rejects += r;
        sent += s;
    }
    assert_eq!(rejects, 2);
    // The first probe finds `f` behind and carries nothing; the probe after `f`'s last index
    // carries all from there; once matched, everything after the match, each entry once.
    let last = c.raft(b).last_index();
    assert_eq!(sent as u64, (last - tail) + (last - common));
    assert_eq!(c.raft(f).last_index(), c.raft(b).last_index());
    assert_eq!(c.raft(f).commit(), c.raft(b).commit());
}
