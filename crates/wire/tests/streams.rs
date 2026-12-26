//! A connection's stream as the relay uses it: written to after a wait, taken in two and joined
//! again, from a thread of its own.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use pscale_wire::{Seats, Stream, listen};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpSocket;
use tokio::runtime::{Builder, Runtime};

const PART: usize = 64 << 10;
const PARTS: usize = 400;

/// Answers each byte with itself. Before it answers `L` it waits, then sends much more; it
/// reads the byte after `P` and answers it in two halves.
async fn serve(mut s: Stream, seats: Arc<Seats>) -> io::Result<()> {
    loop {
        let mut one = [0];
        if s.read(&mut one).await? == 0 {
            return Ok(());
        }
        match one[0] {
            b'L' => {
                tokio::task::yield_now().await;
                for _ in 0..PARTS {
                    s.say(&[b'l'; PART]).await?;
                }
            }
            b'P' => {
                let (mut from, mut to, rest) = s.part()?;
                from.read_exact(&mut one).await?;
                // It waited for that, and holds none.
                let held = seats.taken() as u8;
                to.write_all(&[one[0], held]).await?;
                s = Stream::join(from, to, rest)?;
            }
            _ => s.say(&one).await?,
        }
    }
}

/// A client of a server with one shared thread, which gives one connection a thread of its own.
fn start() -> (TcpStream, Arc<Seats>, Runtime) {
    start_as(Seats::new(1, 2 << 20), "127.0.0.1:0")
}

/// The same with `seats`, for a client whose address is `from`.
fn start_as(seats: Seats, from: &str) -> (TcpStream, Arc<Seats>, Runtime) {
    let mut b = Builder::new_multi_thread();
    let rt = b.worker_threads(1).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"));
    let listener = listener.unwrap();
    let client = rt.block_on(async {
        let client = TcpSocket::new_v4().unwrap();
        client.bind(from.parse().unwrap()).unwrap();
        client.connect(listener.local_addr().unwrap()).await
    });
    let client = client.unwrap().into_std().unwrap();
    client.set_nonblocking(false).unwrap();
    client.set_nodelay(true).unwrap();
    let seats = Arc::new(seats);
    let of = Arc::clone(&seats);
    let each = move |s| serve(s, Arc::clone(&of));
    rt.spawn(listen(listener, Arc::clone(&seats), Arc::new(|_| {}), each));
    (client, seats, rt)
}

fn until_own(c: &mut TcpStream, seats: &Seats) {
    let mut one = [0];
    for _ in 0..20_000 {
        c.write_all(b"e").unwrap();
        c.read_exact(&mut one).unwrap();
        assert_eq!(one, *b"e");
        if seats.taken() == 1 {
            return;
        }
    }
    panic!("it gets no thread");
}

/// Once its answer has waited, a connection is a shared thread's again, which must not wait for a
/// client that reads slowly.
#[test]
fn a_slow_reader_does_not_hold_a_shared_thread() {
    let (mut c, seats, rt) = start();
    // The longest that a task had to wait for its turn, in ms.
    let late = Arc::new(AtomicU64::new(0));
    until_own(&mut c, &seats);
    let (noted, start) = (Arc::clone(&late), Instant::now());
    rt.spawn(async move {
        let mut last = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(5)).await;
            noted.fetch_max(last.elapsed().as_millis() as u64, Relaxed);
            last = Instant::now();
        }
    });
    // It must have run a first time, or one that never runs would not be late.
    while late.load(Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    c.write_all(b"L").unwrap();
    let mut part = vec![0; PART];
    for _ in 0..PARTS {
        c.read_exact(&mut part).unwrap();
        assert!(part.iter().all(|b| *b == b'l'));
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!(start.elapsed() > Duration::from_millis(1_100));
    std::thread::sleep(Duration::from_millis(50));
    let late = late.load(Relaxed);
    assert!(late < 600, "a task waited {late} ms for its turn");
}

/// One with a thread of its own is taken in two, as when its data moves to another node, and
/// joined, as when it comes back.
#[test]
fn one_with_its_own_thread_is_parted_and_joined() {
    let (mut c, seats, _rt) = start();
    for _ in 0..3 {
        until_own(&mut c, &seats);
        c.write_all(b"P").unwrap();
        // On a busy machine it may be a while until it waits for the next byte.
        let begun = Instant::now();
        while seats.taken() == 1 && begun.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
        c.write_all(b"xe").unwrap();
        let mut got = [0; 3];
        c.read_exact(&mut got).unwrap();
        assert_eq!(got, [b'x', 0, b'e']);
    }
}

/// The higher bound is for clients that have the server's address, not for any other.
#[test]
fn a_client_from_elsewhere_is_held_to_the_lower_bound() {
    let seats = || Seats::new(0, 2 << 20).with_near(1);
    let (mut c, near, _rt) = start_as(seats(), "127.0.0.1:0");
    until_own(&mut c, &near);
    let (mut c, far, _rt) = start_as(seats(), "127.0.0.2:0");
    let mut one = [0];
    for _ in 0..500 {
        c.write_all(b"e").unwrap();
        c.read_exact(&mut one).unwrap();
        assert_eq!(far.taken(), 0);
    }
}
