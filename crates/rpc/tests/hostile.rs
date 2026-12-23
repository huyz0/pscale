//! Peers that are not what they should be: strangers, the silent, and those that send what no node
//! sends.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Echo, From, LIMIT, Pipes, ms, run, start};
use pscale_rpc::{Accepted, Channel, Lost, Network, NodeId, Refusal, Settings};
use tokio::time::timeout;

/// Shows `net` a peer that greets as node 1 for `purpose` (1: messages, 2: channels).
async fn intrude(
    net: &Network,
    purpose: u8,
) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<Refusal>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut here, there) = tokio::io::duplex(1 << 20);
    let a = Accepted {
        stream: Box::new(there),
        proves: Box::new(|_| true),
    };
    let end = tokio::spawn(net.accept(a));
    let mut g = b"\0\0\0\x3b\x01\0\0\0\0pscale\0r\0\x01".to_vec();
    g.push(purpose);
    g.extend(1u64.to_be_bytes());
    g.extend(2u64.to_be_bytes());
    g.extend(common::CLUSTER);
    here.write_all(&g).await.unwrap();
    here.read_exact(&mut g).await.unwrap();
    assert_eq!(g[4], 1, "greeted");
    (here, end)
}

#[test]
fn a_new_connection_takes_the_place_of_the_peers_last() {
    run(async {
        let b = start(
            2,
            &Pipes::default(),
            &[1],
            Settings::default(),
            Arc::<Echo>::default(),
        );
        let (_x, first) = intrude(&b, 1).await;
        let (_y, other) = intrude(&b, 2).await;
        ms(1).await;
        assert!(!first.is_finished() && !other.is_finished());
        let (_z, second) = intrude(&b, 1).await;
        ms(1).await;
        assert!(first.is_finished() && !second.is_finished() && !other.is_finished());
        // The one that ended did not take the new one's place away.
        let (_w, _third) = intrude(&b, 1).await;
        ms(1).await;
        assert!(second.is_finished());
    });
}

#[test]
fn bytes_that_no_peer_sends_end_the_connection() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    use tokio::io::AsyncWriteExt;
    // One of each kind of breach, then noise: alone, and after frames that are right.
    let head = |len: u32, kind: u8| [&len.to_be_bytes()[..], &[kind, 0, 0, 0, 1]].concat();
    let breaches = [
        head(0, 0),
        head(0, 12),
        head((64 << 10) + 1, 7),
        head(0, 1),
        head(1, 5),
    ];
    let noise = (
        any::<bool>(),
        1u8..3,
        prop::collection::vec(any::<u8>(), 9..2000),
    );
    let feed = |right: bool, purpose: u8, bytes: Vec<u8>| {
        run(async {
            let echo = Arc::<Echo>::default();
            let b = start(
                2,
                &Pipes::default(),
                &[1],
                Settings::default(),
                echo.clone(),
            );
            let (mut s, end) = intrude(&b, purpose).await;
            if right {
                let one = if purpose == 1 {
                    [head(3, 4), b"abc".to_vec()].concat()
                } else {
                    head(0, 5)
                };
                s.write_all(&one).await.unwrap();
            }
            let _ = s.write_all(&bytes).await;
            drop(s);
            let r = timeout(Duration::from_secs(1), end).await.unwrap().unwrap();
            let heard = echo.heard.lock().unwrap().len() + echo.begun.lock().unwrap().len();
            (r, heard)
        })
    };
    for b in &breaches {
        for right in [false, true] {
            let whole = [&b[..], &[0; 9]].concat();
            let (r, heard) = feed(right, 2, whole);
            let bad = matches!(&r, Refusal::Io(e) if e.kind() == std::io::ErrorKind::InvalidData);
            assert!(bad, "{b:?}: {r}");
            assert_eq!(heard, usize::from(right));
        }
        // Cut short, it is no more than a connection that broke.
        let (r, _) = feed(true, 2, b[..8].to_vec());
        assert!(matches!(&r, Refusal::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof));
    }
    let mut runner = TestRunner::new(Config::with_cases(200));
    let r = runner.run(&noise, |(right, purpose, bytes)| {
        prop_assert!(matches!(feed(right, purpose, bytes).0, Refusal::Io(_)));
        Ok(())
    });
    r.unwrap();
}

#[test]
fn a_node_that_answers_as_another_is_not_talked_to() {
    run(async {
        // It takes the greeting and gives it back as it was: from this node, not from 2.
        let pipes = Pipes::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Box<dyn pscale_rpc::Stream>>();
        pipes.lock().nodes.insert(2, tx);
        tokio::spawn(async move {
            while let Some(s) = rx.recv().await {
                let (mut r, mut w) = tokio::io::split(s);
                let _ = tokio::io::copy(&mut r, &mut w).await;
            }
        });
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        ms(1000).await;
        assert!(!a.is_connected(2));
        assert!(a.why_not(2).unwrap().contains("does not speak"));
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
                "its cluster key, cluster file or object store is another one",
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
