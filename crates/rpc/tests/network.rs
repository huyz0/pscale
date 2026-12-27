//! Nodes that talk, and what each sees when another one stops to.

mod common;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use common::{Echo, LIMIT, Pipes, ms, pair, run, start, start_with};
use pscale_rpc::{Channel, Handler, Lost, NodeId, Settings};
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

/// Keeps what it hears, a channel's end too.
#[derive(Clone, Default)]
struct Hears(Arc<Mutex<Vec<Bytes>>>);

impl Handler for Hears {
    fn message(&self, _: NodeId, m: Bytes) {
        self.0.lock().unwrap().push(m);
    }

    fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let hears = self.clone();
        Box::pin(async move {
            c.gone().await;
            hears.0.lock().unwrap().push("gone".into());
        })
    }
}

#[test]
fn what_nobody_waits_for_comes_with_the_next_message_or_a_push() {
    run(async {
        let pipes = Pipes::default();
        let hears = Hears::default();
        let _b = start(
            2,
            &pipes,
            &[1],
            Settings::default(),
            Arc::new(hears.clone()),
        );
        let a = start(
            1,
            &pipes,
            &[2],
            Settings::default(),
            Arc::new(Echo::default()),
        );
        while !a.is_connected(2) {
            ms(1).await;
        }
        ms(10).await;
        let heard = || std::mem::take(&mut *hears.0.lock().unwrap());
        let c = a.open(2).unwrap();
        c.leave_later();
        ms(10).await;
        drop(c);
        assert!(a.message_later(2, b"late"));
        ms(100).await;
        assert!(heard().is_empty());
        a.push();
        ms(10).await;
        let mut both = heard();
        both.sort();
        assert_eq!(both, ["gone", "late"]);
        assert!(a.message_later(2, b"late") && a.message(2, b"next"));
        ms(10).await;
        assert_eq!(heard(), ["late", "next"]);
    });
}

#[test]
fn a_channel_says_if_there_is_something_to_take() {
    run(async {
        let (_, [a, b], _) = pair(Settings::default()).await;
        let c = a.open(2).unwrap();
        assert!(!c.has_news());
        c.send(b"one").await.unwrap();
        while !c.has_news() {
            ms(1).await;
        }
        assert!(c.recv(LIMIT).await.unwrap().is_some());
        assert!(!c.has_news());
        drop(b);
        while !c.has_news() {
            ms(1).await;
        }
        assert!(c.recv(LIMIT).await.is_err());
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

#[test]
fn all_that_wait_on_a_channel_are_told_when_it_ends() {
    run(async {
        let pipes = Pipes::default();
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        let _b = start(2, &pipes, &[1], Settings::default(), Arc::<Deaf>::default());
        ms(1000).await;
        let c = Arc::new(a.open(2).unwrap());
        let (r, g) = (Arc::clone(&c), Arc::clone(&c));
        let waits = tokio::spawn(async move { r.recv(LIMIT).await });
        let gone = tokio::spawn(async move { g.gone().await });
        let big = vec![0; LIMIT];
        assert!(timeout(Duration::from_secs(1), c.send(&big)).await.is_err());
        assert_eq!(
            timeout(Duration::from_secs(1), waits)
                .await
                .unwrap()
                .unwrap(),
            Err(Lost::Gone)
        );
        timeout(Duration::from_secs(1), gone)
            .await
            .unwrap()
            .unwrap();
    });
}

/// Answers before it has heard all, and leaves.
struct Curt;

impl Handler for Curt {
    fn message(&self, _: NodeId, _: Bytes) {}
    fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            c.send(b"no").await.unwrap();
            c.finish();
        })
    }
}

#[test]
fn a_message_over_the_limit_wakes_who_sends() {
    run(async {
        let pipes = Pipes::default();
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        let _b = start(2, &pipes, &[1], Settings::default(), Arc::new(Wordy));
        ms(1000).await;
        let c = a.open(2).unwrap();
        let big = vec![0; LIMIT];
        let all = async { tokio::join!(c.send(&big), c.gone(), c.recv(4)) };
        let (sent, (), got) = timeout(Duration::from_secs(1), all).await.unwrap();
        assert_eq!((sent, got), (Err(Lost::Gone), Err(Lost::TooLong)));
    });
}

/// Says more than it is asked, and hears nothing.
struct Wordy;

impl Handler for Wordy {
    fn message(&self, _: NodeId, _: Bytes) {}
    fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            ms(10).await;
            c.send(b"12345").await.unwrap();
            // It does not notice either that the other has left.
            ms(1_000_000).await;
        })
    }
}

#[test]
fn an_early_answer_is_heard() {
    run(async {
        let pipes = Pipes::default();
        let a = start(1, &pipes, &[2], Settings::default(), Arc::<Echo>::default());
        let _b = start(2, &pipes, &[1], Settings::default(), Arc::new(Curt));
        ms(1000).await;
        let c = a.open(2).unwrap();
        assert_eq!(c.send(&vec![0; LIMIT]).await, Err(Lost::Gone));
        assert_eq!(c.recv(LIMIT).await, Ok(Some(Bytes::from("no"))));
        assert_eq!(c.recv(LIMIT).await, Ok(None));
    });
}

#[test]
fn two_large_messages_at_once_do_not_mix() {
    run(async {
        let (_, [a, _b], _) = pair(Settings::default()).await;
        let c = a.open(2).unwrap();
        let (x, y) = (vec![1; LIMIT - 1], vec![3; LIMIT - 1]);
        let hear = async {
            for _ in 0..2 {
                let m = c.recv(LIMIT).await.unwrap().unwrap();
                assert!(m.len() == LIMIT && m[1..].iter().all(|b| *b == m[1]));
            }
        };
        let (p, q, ()) = tokio::join!(c.send(&x), c.send(&y), hear);
        p.and(q).unwrap();
    });
}

/// Wake-ups that cross threads: whoever misses one waits until the deadline. Every second channel is in a
/// lane, on a thread of its own.
#[test]
fn on_many_threads_nobody_waits_for_ever() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let own = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (here, on) = (rt.handle().clone(), own.handle().clone());
    std::thread::spawn(move || own.block_on(std::future::pending::<()>()));
    let work = async {
        let (pipes, all) = (Pipes::default(), Settings::default());
        let echo = Arc::<Echo>::default;
        let _b = start(2, &pipes, &[1, 2], all.clone(), echo());
        let mut lane = None;
        let a = start_with(1, &pipes, &[1, 2], all, echo(), |a| {
            lane = Some(a.add_lane(&on))
        });
        let lane = lane.unwrap();
        while !a.is_connected(2) {
            ms(1).await;
        }
        assert!(a.open_in(lane, 3).is_none());
        while a.open_in(lane, 2).is_none() {
            ms(1).await;
        }
        let mut all = Vec::new();
        for i in 0..64usize {
            let a = Arc::clone(&a);
            let (on, lane) = match i % 2 {
                0 => (&here, None),
                _ => (&on, Some(lane)),
            };
            all.push(on.spawn(async move {
                for n in 0..40usize {
                    let c = lane.map_or_else(|| a.open(2), |l| a.open_in(l, 2)).unwrap();
                    let m = vec![i as u8; if n % 8 == 0 { 300_000 } else { n }];
                    let (sent, got) = tokio::join!(c.send(&m), c.recv(LIMIT));
                    sent.unwrap();
                    assert!(got.unwrap().unwrap()[1..] == m);
                }
            }));
        }
        for t in all {
            t.await.unwrap();
        }
    };
    let within = async { timeout(Duration::from_secs(60), work).await };
    rt.block_on(within).unwrap();
}

/// A peer has as many channels as the settings say, however many lanes there are to it.
#[test]
fn a_lane_does_not_add_to_a_peer_s_channels() {
    run(async {
        let settings = Settings {
            channels: 2,
            ..Settings::default()
        };
        let (pipes, echo) = (Pipes::default(), Arc::<Echo>::default);
        let _b = start(2, &pipes, &[1, 2], settings.clone(), echo());
        let mut lanes = Vec::new();
        let a = start_with(1, &pipes, &[1, 2], settings, echo(), |a| {
            let here = tokio::runtime::Handle::current();
            lanes.extend([a.add_lane(&here), a.add_lane(&here)]);
        });
        let [lane, other] = lanes[..] else { panic!() };
        assert_ne!(lane, other);
        ms(1000).await;
        let first = a.open(2).unwrap();
        let second = a.open_in(lane, 2).unwrap();
        assert!(a.open(2).is_none() && a.open_in(lane, 2).is_none());
        drop(first);
        let third = a.open_in(other, 2).unwrap();
        assert!(a.open(2).is_none());
        drop((second, third));
        assert!(a.open(2).is_some());
    });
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
        let (pipes, [a, b], _) = pair(Settings::default()).await;
        let c = b.open(1).unwrap();
        c.send(b"x").await.unwrap();
        drop(a);
        ms(1).await;
        assert!(!b.is_connected(1));
        c.gone().await;
        pipes.break_to(2);
        let dialled = pipes.lock().dialled;
        pipes.lock().nodes.remove(&2);
        drop(b);
        ms(10_000).await;
        assert_eq!(pipes.lock().dialled, dialled, "nobody dials any more");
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
