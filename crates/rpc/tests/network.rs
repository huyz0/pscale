//! Nodes that talk, and what each sees when another one stops to.

mod common;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use common::{Echo, From, LIMIT, Pipes, ms, pair, run, start};
use pscale_rpc::{Accepted, Channel, Handler, Lost, Network, NodeId, Refusal, Settings};
use tokio::time::timeout;

#[test]
fn messages_and_channels_go_both_ways() {
    run(async {
        let (_, [a, b], [ea, eb]) = pair(Settings::default()).await;
        assert!(a.message(2, b"to b") && b.message(1, b"to a"));
        assert!(!a.message(1, b"") && !a.message(3, b""), "no such peer");
        assert!(a.open(3).is_none() && a.open(1).is_none());
        let c = a.open(2).unwrap();
        let big = vec![9; LIMIT - 1];
        for m in [&b"x"[..], b"", &big] {
            // At once: neither side could hold all of it.
            let (sent, got) = tokio::join!(c.send(m), c.recv(LIMIT));
            sent.unwrap();
            assert!(got.unwrap().unwrap() == [&[2], m].concat());
        }
        c.finish();
        assert_eq!(c.recv(LIMIT).await, Ok(None));
        let d = b.open(1).unwrap();
        d.send(b"y").await.unwrap();
        assert_eq!(d.recv(LIMIT).await, Ok(Some(Bytes::from(&b"\x01y"[..]))));
        assert_eq!(*ea.heard.lock().unwrap(), [(2, Bytes::from("to a"))]);
        assert_eq!(*eb.heard.lock().unwrap(), [(1, Bytes::from("to b"))]);
        assert_eq!(*eb.begun.lock().unwrap(), [1]);
    });
}

#[test]
fn a_thousand_channels_do_not_mix() {
    run(async {
        let (_, [a, _b], _) = pair(Settings::default()).await;
        let mut all = Vec::new();
        for i in 0..1000u32 {
            let c = a.open(2).unwrap();
            all.push(tokio::spawn(async move {
                for n in 0..5u32 {
                    let m = [i.to_be_bytes(), n.to_be_bytes()].concat();
                    c.send(&m).await.unwrap();
                    let got = c.recv(LIMIT).await.unwrap().unwrap();
                    assert_eq!(got[1..], m);
                }
            }));
        }
        for t in all {
            t.await.unwrap();
        }
    });
}

#[test]
fn a_wait_for_room_goes_on_as_one_for_credit() {
    run(async {
        let (_, [a, _b], _) = pair(Settings::default()).await;
        ms(2_000).await;
        let began = tokio::time::Instant::now();
        // Together more than channels may have waiting before they wait for that too.
        let mut all = Vec::new();
        for _ in 0..30 {
            let c = a.open(2).unwrap();
            all.push(tokio::spawn(async move {
                let big = vec![0; LIMIT - 1];
                let (sent, got) = tokio::join!(c.send(&big), c.recv(LIMIT));
                sent.unwrap();
                assert_eq!(got.unwrap().unwrap().len(), LIMIT);
            }));
        }
        for t in all {
            t.await.unwrap();
        }
        // Each side's sign of life would wake it too.
        assert!(began.elapsed() < Duration::from_millis(100));
    });
}

#[test]
fn what_is_lost_is_said() {
    let said = [Lost::Gone, Lost::TooLong].map(|l| l.to_string());
    assert!(said[0].contains("is lost") && said[1].contains("over the limit"));
}

/// Never reads a channel, and says when its peer has left.
#[derive(Default)]
struct Deaf(Arc<Mutex<usize>>);

impl Handler for Deaf {
    fn message(&self, _: NodeId, _: Bytes) {}
    fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let left = Arc::clone(&self.0);
        Box::pin(async move {
            c.gone().await;
            *left.lock().unwrap() += 1;
        })
    }
}

#[test]
fn one_who_does_not_listen_stops_only_its_own_channel() {
    run(async {
        let pipes = Pipes::default();
        let deaf = Deaf::default();
        let left = Arc::clone(&deaf.0);
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        let _b = start(2, &pipes, &[1], Settings::default(), Arc::new(deaf));
        ms(1000).await;
        let c = a.open(2).unwrap();
        let big = vec![0; LIMIT];
        // For ever, though the connection lives.
        assert!(
            timeout(Duration::from_secs(100), c.send(&big))
                .await
                .is_err()
        );
        assert!(a.is_connected(2));
        // Cut in the middle of a message, the channel cannot be used again.
        assert_eq!(c.send(b"x").await, Err(Lost::Gone));
        ms(1).await;
        assert_eq!(*left.lock().unwrap(), 1);
        let d = a.open(2).unwrap();
        d.send(b"small").await.unwrap();
        drop(d);
        ms(1).await;
        assert_eq!(*left.lock().unwrap(), 2);
    });
}

#[test]
fn a_dropped_wait_loses_nothing() {
    run(async {
        let (_, [a, _b], _) = pair(Settings::default()).await;
        let c = a.open(2).unwrap();
        assert!(
            timeout(Duration::from_secs(1), c.recv(LIMIT))
                .await
                .is_err()
        );
        c.send(b"x").await.unwrap();
        assert_eq!(c.recv(LIMIT).await, Ok(Some(Bytes::from(&b"\x02x"[..]))));
    });
}

#[test]
fn a_broken_connection_ends_its_channels_and_is_made_again() {
    run(async {
        let (pipes, [a, _b], [_, eb]) = pair(Settings::default()).await;
        let c = a.open(2).unwrap();
        c.send(b"x").await.unwrap();
        c.recv(LIMIT).await.unwrap();
        c.send(b"unanswered").await.unwrap();
        pipes.break_to(2);
        assert_eq!(c.recv(LIMIT).await, Err(Lost::Gone));
        c.gone().await;
        assert_eq!(c.send(b"y").await, Err(Lost::Gone));
        ms(1).await;
        assert!(a.open(2).is_none());
        ms(300).await;
        let d = a.open(2).unwrap();
        assert_eq!(
            c.send(b"y").await,
            Err(Lost::Gone),
            "the old one stays lost"
        );
        d.send(b"z").await.unwrap();
        assert_eq!(d.recv(LIMIT).await, Ok(Some(Bytes::from(&b"\x02z"[..]))));
        assert_eq!(*eb.begun.lock().unwrap(), [1, 1], "nothing was sent again");
    });
}

#[test]
fn a_network_let_go_of_leaves_its_peers() {
    run(async {
        let (_, [a, b], _) = pair(Settings::default()).await;
        let c = b.open(1).unwrap();
        c.send(b"x").await.unwrap();
        drop(a);
        ms(1).await;
        assert!(!b.is_connected(1));
        c.gone().await;
    });
}

/// A peer that answers the greeting and is then silent, or speaks but takes nothing.
async fn half_dead(speaks: bool) -> (Arc<Network>, Channel) {
    use pscale_rpc::Stream;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc::unbounded_channel;
    let pipes = Pipes::default();
    let (tx, mut rx) = unbounded_channel::<Box<dyn Stream>>();
    pipes.lock().nodes.insert(2, tx);
    tokio::spawn(async move {
        while let Some(mut s) = rx.recv().await {
            tokio::spawn(async move {
                let mut greeting = [0; 9 + 59];
                s.read_exact(&mut greeting).await.unwrap();
                // The same with the two nodes' numbers exchanged.
                let (from, to) = (9 + 11, 9 + 19);
                (greeting[from + 7], greeting[to + 7]) = (2, 1);
                s.write_all(&greeting).await.unwrap();
                loop {
                    ms(1000).await;
                    let alive = [0, 0, 0, 0, 11, 0, 0, 0, 0];
                    if speaks && s.write_all(&alive).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    let settings = Settings {
        retry: Duration::from_secs(1000),
        ..Settings::default()
    };
    let a = start(1, &pipes, &[2], settings, Arc::<Echo>::default());
    ms(100).await;
    let c = a.open(2).unwrap();
    (a, c)
}

#[test]
fn a_silent_peer_is_gone_after_its_time() {
    run(async {
        let (a, c) = half_dead(false).await;
        assert!(timeout(Duration::from_secs(9), c.gone()).await.is_err());
        timeout(Duration::from_secs(4), c.gone()).await.unwrap();
        ms(1).await;
        assert!(!a.is_connected(2) && a.open(2).is_none() && !a.message(2, b""));
        assert_eq!(a.why_not(2).unwrap(), "timed out");
        assert_eq!(c.recv(LIMIT).await, Err(Lost::Gone));
    });
}

#[test]
fn a_peer_that_speaks_and_takes_nothing_is_gone_too() {
    run(async {
        let (a, c) = half_dead(true).await;
        // More than the pipe holds.
        let _ = timeout(Duration::from_secs(1), c.send(&vec![0; 200_000])).await;
        ms(8_000).await;
        assert!(a.is_connected(2));
        ms(5_000).await;
        assert!(!a.is_connected(2));
    });
}

#[test]
fn idle_connections_live() {
    run(async {
        let (pipes, [a, b], _) = pair(Settings::default()).await;
        let dialled = pipes.lock().dialled;
        ms(3_600_000).await;
        assert!(a.is_connected(2) && b.is_connected(1));
        assert_eq!(pipes.lock().dialled, dialled);
    });
}

#[test]
fn a_peer_that_comes_later_is_found() {
    run(async {
        let pipes = Pipes::default();
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        ms(5_000).await;
        assert!(!a.is_connected(2));
        assert_eq!(a.why_not(2).unwrap(), "connection refused");
        let _b = start(2, &pipes, &[1], Settings::default(), Arc::<Echo>::default());
        ms(300).await;
        assert!(a.is_connected(2));
        assert_eq!(a.why_not(2), None);
    });
}

#[test]
fn who_is_not_of_the_cluster_is_told_so() {
    run(async {
        // What the peer that dials says of itself, whether it can prove it, and the answer.
        let cases: [(NodeId, [u8; 32], NodeId, bool, &str); 5] = [
            (
                3,
                common::CLUSTER,
                2,
                true,
                "the cluster file does not name it",
            ),
            (
                1,
                [8; 32],
                2,
                true,
                "its cluster key or cluster file is another one",
            ),
            (
                1,
                common::CLUSTER,
                2,
                false,
                "its certificate is not that of the node it says it is",
            ),
            (
                1,
                common::CLUSTER,
                9,
                true,
                "it takes this node for another one",
            ),
            (
                1,
                [8; 32],
                2,
                false,
                "its certificate is not that of the node it says it is",
            ),
        ];
        for (me, cluster, to, proven, why) in cases {
            let pipes = Pipes::default();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            pipes.lock().nodes.insert(to, tx);
            let echo = Arc::<Echo>::default();
            let b = start(
                2,
                &Pipes::default(),
                &[1],
                Settings::default(),
                echo.clone(),
            );
            let dial = From(me, pipes);
            let s = Settings::default();
            let a = Network::start(me, cluster, [to], s, dial, Arc::<Echo>::default());
            let stream = rx.recv().await.unwrap();
            let proves = Box::new(move |_| proven);
            let r = b.accept(Accepted { stream, proves }).await;
            assert!(matches!(r, Refusal::Here(w) if w == why), "{r}");
            ms(1).await;
            assert_eq!(a.why_not(to), Some(format!("refused by it: {why}")));
            assert!(!a.is_connected(to) && echo.begun.lock().unwrap().is_empty());
        }
    });
}

#[test]
fn who_does_not_greet_is_not_waited_for() {
    run(async {
        let b = start(
            2,
            &Pipes::default(),
            &[1],
            Settings::default(),
            Arc::<Echo>::default(),
        );
        let (stream, _open) = tokio::io::duplex(10);
        let a = Accepted {
            stream: Box::new(stream),
            proves: Box::new(|_| true),
        };
        let r = timeout(Duration::from_secs(11), b.accept(a)).await.unwrap();
        assert!(matches!(r, Refusal::Io(e) if e.kind() == std::io::ErrorKind::TimedOut));
    });
}
