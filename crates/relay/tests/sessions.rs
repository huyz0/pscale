//! Sessions of clients at any node, while the node that serves their data changes.

mod common;

use common::pipes::{ms, run};
use common::*;
use pscale_wire::testkit::startup_message;

/// Whoever serves the data, the client sees the same.
#[test]
fn a_session_is_the_same_from_any_node() {
    run(async {
        let c = Cluster::new(2).await;
        for node in 1..=3 {
            let mut a = c.client(node).await;
            assert_eq!(a.run("show").await, "SHOW first I");
            assert_eq!(a.run("begin").await, "BEGIN T");
            assert_eq!(a.run("fail").await, "22012 E");
            assert_eq!(a.run("x").await, "25P02 E");
            assert_eq!(a.run("rollback").await, "ROLLBACK I");
            let all = [parse("s", "x"), bind("s"), execute(), sync()].concat();
            assert_eq!(a.ask(&all).await, "1 2 X I");
            assert_eq!(a.run("big;big").await, "BIG BIG I");
            a.say(&[query("a"), query("b"), prepared("s")].concat())
                .await;
            assert_eq!(a.answers(3).await, "A I B I 2 X I");
            assert_eq!(
                (c.relay(node).clients(), c.relay(2).hosted()),
                (1, usize::from(node != 2))
            );
            a.say(b"X\0\0\0\x04").await;
            assert_eq!(a.answers(1).await, "");
            a.served.await.unwrap();
            ms(100).await;
            assert_eq!((c.relay(node).clients(), c.relay(2).hosted()), (0, 0));
        }
        assert!(c.world.ran().iter().all(|(n, _)| *n == 2));
    });
}

/// `(node of the client, leader before, leader after)`.
const MOVES: [(u64, u64, u64); 4] = [(1, 2, 3), (1, 1, 2), (1, 2, 1), (1, 2, 2)];

/// A node that lives gives its sessions up when nothing is under way, and hands back what it has
/// not begun.
#[test]
fn an_idle_session_goes_on_where_its_data_went() {
    for (at, before, after) in MOVES {
        run(async {
            let c = Cluster::new(before).await;
            let mut a = c.client(at).await;
            a.run("set second").await;
            assert_eq!(
                a.ask(&[parse("s", "one"), parse("", "two"), sync()].concat())
                    .await,
                "1 1 I"
            );
            assert_eq!(
                a.ask(&[parse("t", "x"), message_close("t"), sync()].concat())
                    .await,
                "1 3 I"
            );
            c.world.lead(None);
            c.world.ran();
            // Many at once, the first cut in the middle.
            let all = [query("show"), query("y"), prepared("s"), prepared("")].concat();
            let (now, later) = all.split_at(all.len() - 20);
            a.say(now).await;
            ms(1000).await;
            assert_eq!(c.world.ran(), []);
            c.world.lead(after);
            a.say(later).await;
            // The query before it took the unnamed statement.
            assert_eq!(a.answers(4).await, "SHOW second I Y I 2 ONE I 26000 I");
            assert!(c.world.ran().iter().all(|(n, _)| *n == after));
            assert_eq!(a.ask(&[parse("s", "x"), sync()].concat()).await, "42P05 I");
            assert_eq!(a.ask(&prepared("t")).await, "26000 I");
        });
    }
}

fn message_close(name: &str) -> Vec<u8> {
    pscale_wire::testkit::message(b'C', &[b"S", name.as_bytes(), &[0]].concat())
}

/// The unnamed statement goes along, and those that were dropped do not.
#[test]
fn the_statements_that_are_left_go_along() {
    run(async {
        let c = Cluster::new(2).await;
        let mut a = c.client(1).await;
        a.ask(&[parse("s", "one"), sync()].concat()).await;
        assert_eq!(a.run("drop").await, "DROP I");
        a.ask(&[parse("", "two"), parse("r", "three"), sync()].concat())
            .await;
        for leader in [3, 1, 2] {
            c.world.lead(leader);
            assert_eq!(a.ask(&prepared("")).await, "2 TWO I");
            assert_eq!(a.ask(&prepared("s")).await, "26000 I");
        }
        assert_eq!(a.ask(&prepared("r")).await, "2 THREE I");
        let ran = c.world.ran();
        assert!(ran.contains(&(2, "parse three [23]".into())), "{ran:?}");
    });
}

/// A transaction does not move. The node that began it says so and keeps the session until it is over.
#[test]
fn a_transaction_fails_where_it_is_and_the_session_goes_on() {
    for (at, before, after) in MOVES[..3].iter().copied() {
        run(async {
            let c = Cluster::new(before).await;
            let mut a = c.client(at).await;
            a.run("begin").await;
            a.run("y").await;
            c.world.lead(after);
            assert_eq!(a.run("x").await, "40001 E");
            assert_eq!(a.run("x").await, "25P02 E");
            c.world.ran();
            // Which node it asks does not matter: nothing is to be undone.
            c.world.lead(before);
            assert_eq!(a.run("rollback").await, "ROLLBACK I");
            c.world.lead(after);
            assert_eq!(a.run("x").await, "X I");
            assert_eq!(
                c.world.ran(),
                [(before, "rollback".into()), (after, "x".into())]
            );
        });
    }
}

/// A block in which nothing was done yet is no more than its modes, and those go along.
#[test]
fn a_block_that_has_only_begun_moves() {
    for (at, before, after) in MOVES[..3].iter().copied() {
        run(async {
            let c = Cluster::new(before).await;
            let mut a = c.client(at).await;
            assert_eq!(a.run("begin 3").await, "BEGIN 3 T");
            c.world.lead(after);
            assert_eq!(a.run("mode").await, "MODE 3 T");
            // Its old node would fail one block of a chain after the other.
            c.world.lead(before);
            assert_eq!(a.run("x").await, "40001 E");
            assert_eq!(a.run("chain").await, "CHAIN T");
            assert_eq!(a.run("mode").await, "MODE 3 T");
            assert_eq!(a.run("commit").await, "COMMIT I");
            let ran = c.world.ran();
            assert_eq!(ran.last(), Some(&(before, "commit".into())));
        });
    }
}

/// So do those of one that was lost, for the block chained to it.
#[test]
fn a_lost_block_s_modes_are_the_next_one_s() {
    run(async {
        let c = Cluster::new(2).await;
        let mut a = c.client(1).await;
        a.run("begin 3").await;
        a.run("y").await;
        c.world.lead(3);
        c.cut(2);
        ms(100).await;
        assert_eq!(a.run("y").await, "40001 E");
        assert_eq!(a.run("chain").await, "CHAIN T");
        assert_eq!(a.run("mode").await, "MODE 3 T");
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

/// The session's node is gone with whatever it did.
#[test]
fn a_lost_node_ends_what_was_under_way_and_no_more() {
    struct Case {
        before: Vec<Vec<u8>>,
        /// Sent when the node is lost, `hang` keeping it under way.
        under_way: Vec<u8>,
        /// The `ReadyForQuery`s that come for it.
        ends: usize,
        told: &'static str,
        next: (Vec<u8>, &'static str),
    }
    let hang = || [parse("", "hang"), bind(""), execute()].concat();
    let cases = [
        Case {
            before: vec![query("set second")],
            under_way: vec![],
            ends: 0,
            told: "",
            next: (query("show"), "SHOW second I"),
        },
        Case {
            before: vec![query("set second"), [parse("s", "one"), sync()].concat()],
            under_way: [query("hang"), query("a")].concat(),
            ends: 2,
            told: "08007 I 08007 I",
            next: (prepared("s"), "2 ONE I"),
        },
        // A setting whose end the client did not see is not kept.
        Case {
            before: vec![],
            under_way: query("set third;hang"),
            ends: 1,
            told: "08007 I",
            next: (query("show"), "SHOW first I"),
        },
        Case {
            before: vec![query("begin"), query("y")],
            under_way: vec![],
            ends: 0,
            told: "",
            next: (query("a"), "40001 E"),
        },
        Case {
            before: vec![query("begin"), query("y")],
            under_way: vec![],
            ends: 0,
            told: "",
            next: (query("rollback"), "ROLLBACK I"),
        },
        Case {
            before: vec![query("begin")],
            under_way: query("hang"),
            ends: 1,
            told: "08007 E",
            next: (query("a"), "25P02 E"),
        },
        Case {
            before: vec![query("begin"), query("fail")],
            under_way: vec![],
            ends: 0,
            told: "",
            next: (query("a"), "25P02 E"),
        },
        Case {
            before: vec![],
            under_way: [hang(), sync(), query("a")].concat(),
            ends: 2,
            told: "08007 I 08007 I",
            next: (query("a"), "A I"),
        },
        // The rest of a batch is skipped, whoever hears it.
        Case {
            before: vec![],
            under_way: hang(),
            ends: 0,
            told: "",
            next: ([bind(""), execute(), sync()].concat(), "08007 I"),
        },
    ];
    for (i, case) in cases.into_iter().enumerate() {
        run(async {
            let c = Cluster::new(2).await;
            let mut a = c.client(1).await;
            for b in &case.before {
                a.ask(b).await;
            }
            a.say(&case.under_way).await;
            ms(100).await;
            c.world.ran();
            c.world.lead(3);
            c.cut(2);
            ms(100).await;
            if case.ends > 0 {
                assert_eq!(a.answers(case.ends).await, case.told, "{i}");
            }
            assert_eq!(a.ask(&case.next.0).await, case.next.1, "{i}");
            let ran = c.world.ran();
            let again = |s: &String| s.contains("hang") || s.contains("set");
            assert!(
                ran.iter().all(|(n, s)| *n == 3 && !again(s)),
                "{i}: {ran:?}"
            );
        });
    }
}

/// A message cut by the loss of its node is answered once, and its rest forgotten.
#[test]
fn a_message_cut_in_the_middle_is_answered_once() {
    run(async {
        let c = Cluster::new(2).await;
        let mut a = c.client(1).await;
        let long = query(&"x".repeat(50_000));
        let next = query("a");
        for (sent, told) in [(20_000, "08007 I"), (3, "")] {
            let all = [&long[..], &next].concat();
            a.say(&all[..sent]).await;
            ms(100).await;
            let old = c.world.lock().leader.unwrap();
            c.world.lead(5 - old);
            c.pipes.break_to(old);
            if !told.is_empty() {
                assert_eq!(a.answers(1).await, told);
            }
            ms(1000).await;
            a.say(&all[sent..]).await;
            let n = if told.is_empty() { 2 } else { 1 };
            assert!(a.answers(n).await.ends_with("A I"));
        }
    });
}

/// The node is lost and nobody has noticed but those who chose another.
#[test]
fn an_idle_session_does_not_ask_a_node_that_leads_no_more() {
    run(async {
        let c = Cluster::new(2).await;
        let mut a = c.client(1).await;
        a.run("set second").await;
        c.world.lead(3);
        c.cut(2);
        assert_eq!(a.run("show").await, "SHOW second I");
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
