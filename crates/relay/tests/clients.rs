//! Clients that read slowly, send no more, cancel, wait or leave, at any node.

mod common;

use common::pipes::{ms, run};
use common::*;
use pscale_wire::testkit::startup_message;

/// What a session gave back waits for the next node in the room that large messages have.
#[test]
fn what_waits_for_a_node_takes_its_room() {
    run(async {
        let c = Cluster::with(1, 70 << 10).await;
        let long = query(&"x".repeat(60 << 10));
        let (most, rest) = long.split_at(50 << 10);
        let mut large = c.client(1).await;
        large.say(most).await;
        ms(200).await;
        for is_full in [true, false] {
            c.world.lead(2);
            let mut a = c.client(1).await;
            a.say(most).await;
            ms(200).await;
            c.world.lead(None);
            a.say(&rest[..1]).await;
            ms(200).await;
            if is_full {
                assert_eq!(a.answers(1).await, "53200");
                // It leaves its room to others.
                drop(large);
                large = c.dial(3);
            } else {
                c.world.lead(3);
                a.say(&rest[1..]).await;
                assert_eq!(a.answers(1).await, "BIG I");
            }
        }
    });
}

/// An answer that the way to the client has no room for is under way until the client has it all.
#[test]
fn a_client_that_reads_slowly_gets_whole_answers() {
    for ends in [false, true] {
        run(async {
            let c = Cluster::new(2).await;
            let mut a = c.client(1).await;
            a.say(&query("mid")).await;
            ms(200).await;
            if ends {
                a.half_close().await;
            } else {
                c.world.lead(3);
                a.say(&query("show")).await;
            }
            ms(200).await;
            let all = if ends { "BIG I" } else { "BIG I SHOW first I" };
            assert_eq!(a.answers(2).await, all);
        });
    }
}

#[test]
fn a_client_that_sends_no_more_gets_its_answers() {
    run(async {
        let c = Cluster::new(2).await;
        for node in [1, 2] {
            let mut a = c.client(node).await;
            a.say(&[query("nap"), query("x")].concat()).await;
            a.half_close().await;
            assert_eq!(a.answers(3).await, "NAP I X I");
        }
    });
}

#[test]
fn a_client_that_sends_no_more_hears_that_its_node_was_lost() {
    run(async {
        let c = Cluster::new(2).await;
        let mut a = c.client(1).await;
        a.say(&query("hang")).await;
        a.half_close().await;
        ms(100).await;
        c.world.lead(None);
        c.cut(2);
        assert_eq!(a.answers(2).await, "08007 I");
    });
}

#[test]
fn a_client_waits_for_a_node_to_serve_it_but_not_for_ever() {
    run(async {
        let c = Cluster::new(2).await;
        let mut a = c.client(1).await;
        c.world.lead(None);
        a.say(&query("x")).await;
        ms(4000).await;
        c.world.lead(3);
        assert_eq!(a.answers(1).await, "X I");
        c.world.lead(None);
        assert_eq!(a.run("x").await, "57P03");
        // A node that is said to serve it and never does.
        c.world.lead(3);
        let mut a = c.client(1).await;
        c.world.lead(9);
        assert_eq!(a.run("x").await, "57P03");
    });
}

#[test]
fn a_refusal_comes_from_wherever_it_is_said() {
    run(async {
        let c = Cluster::new(2).await;
        for node in [1, 2] {
            let mut a = c.dial(node);
            let got = pscale_wire::testkit::log_in_to("none", "u", "p", async |input| {
                a.say(&input).await;
                a.part().await
            });
            assert!(String::from_utf8_lossy(&got.await).contains("3D000"));
            let mut a = c.dial(node);
            a.say(&startup_message("nobody", "d")).await;
            let _ = a.part().await;
        }
    });
}

/// The process id tells who holds the client, who knows where its session is.
#[test]
fn a_cancel_at_any_node_ends_the_statement() {
    run(async {
        let c = Cluster::new(2).await;
        for (client, asked) in [(1, 1), (1, 2), (1, 3), (2, 1), (2, 2)] {
            let mut a = c.dial(client);
            let hello = log(&mut a).await;
            a.say(&query("hang")).await;
            ms(100).await;
            for (wrong, told) in [(1, false), (0, true)] {
                let mut b = c.dial(asked);
                let (pid, key) = hello;
                let bytes = [16, 80_877_102, pid, key ^ wrong].map(u32::to_be_bytes);
                b.say(&bytes.concat()).await;
                b.served.await.unwrap();
                ms(100).await;
                if told {
                    assert_eq!(a.answers(1).await, "57014 I", "{client} {asked}");
                }
            }
        }
    });
}

/// Each node the session comes to, or back to, can end what it runs.
#[test]
fn a_cancel_ends_the_statement_of_a_session_that_came_back() {
    run(async {
        let c = Cluster::new(1).await;
        let mut a = c.dial(1);
        let (pid, key) = log(&mut a).await;
        for leader in [1, 2, 1, 3, 1] {
            c.world.lead(leader);
            a.say(&query("hang")).await;
            ms(500).await;
            let mut b = c.dial(1);
            let bytes = [16, 80_877_102, pid, key].map(u32::to_be_bytes);
            b.say(&bytes.concat()).await;
            assert_eq!(a.answers(1).await, "57014 I", "{leader}");
        }
    });
}

async fn log(a: &mut Client) -> (u32, u32) {
    let got = pscale_wire::testkit::log_in("u", "p", async |input| {
        a.say(&input).await;
        a.part().await
    });
    let got = got.await;
    let all = pscale_wire::testkit::messages(&got);
    let k = all.iter().find(|m| m.0 == b'K').unwrap().1;
    let n = |at: usize| u32::from_be_bytes(k[at..at + 4].try_into().unwrap());
    (n(0), n(4))
}

/// A cancel request finds its way by the process id alone.
#[test]
fn a_process_id_names_the_client_s_node_and_no_other_client() {
    run(async {
        let c = Cluster::new(2).await;
        let mut seen = std::collections::BTreeSet::new();
        let mut open = Vec::new();
        for node in [1, 2, 3, 1, 2, 3, 1] {
            let mut a = c.dial(node);
            let (pid, _) = log(&mut a).await;
            assert_eq!(u64::from(pid >> 21), node - 1);
            assert!(pid != 0 && seen.insert(pid), "{pid}");
            open.push(a);
        }
    });
}

/// Neither a client nor its node leaves a transaction behind.
#[test]
fn who_leaves_leaves_nothing_behind() {
    run(async {
        let c = Cluster::new(2).await;
        for hangs in [false, true] {
            for node in [false, true] {
                let mut a = c.client(1).await;
                a.run("begin").await;
                if hangs {
                    // As in Postgres, a client that goes away does not end what it sent.
                    a.say(&query(if node { "hang" } else { "nap" })).await;
                }
                ms(100).await;
                assert_eq!(c.world.lock().open, 1);
                if node {
                    c.pipes.break_to(2);
                } else {
                    drop(a);
                }
                ms(2000).await;
                let left = (c.world.lock().open, c.relay(2).hosted());
                // The client that is still there has a session again.
                assert_eq!(left, (0, node.into()), "{hangs} {node}");
            }
        }
    });
}
