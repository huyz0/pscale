//! Busy connections with a thread of their own: who gets one, that it is given back, and that the
//! answers are the same wherever a connection is served.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use pscale_wire::testkit::ConstService;
use pscale_wire::{Seats, Server};
use support::{login, message, send};
use tokio::runtime::{Builder, Runtime};

mod support;

/// A server that gives threads to `most` busy connections, and the runtime it runs on.
fn start(most: usize) -> (SocketAddr, Server<ConstService>, Runtime) {
    start_with(most, 2 << 20)
}

/// The same with `stack` bytes for each thread's stack.
fn start_with(most: usize, stack: usize) -> (SocketAddr, Server<ConstService>, Runtime) {
    start_as(Seats::new(most, stack))
}

/// The same with `seats` for busy connections.
fn start_as(seats: Seats) -> (SocketAddr, Server<ConstService>, Runtime) {
    let server = Server::new(ConstService::default()).with_own_threads(Arc::new(seats));
    let mut b = Builder::new_multi_thread();
    let rt = b.worker_threads(2).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"));
    let listener = listener.unwrap();
    let addr = listener.local_addr().unwrap();
    rt.spawn(server.clone().run(listener));
    (addr, server, rt)
}

struct Client(TcpStream);

impl Client {
    fn new(addr: SocketAddr) -> Client {
        let s = login(addr);
        s.set_nodelay(true).unwrap();
        Client(s)
    }

    /// The types of the messages up to `ReadyForQuery`.
    fn until_ready(&mut self) -> Vec<u8> {
        let mut types = Vec::new();
        while types.last() != Some(&b'Z') {
            types.push(message(&mut self.0).0);
        }
        types
    }

    fn send(&mut self, sql: &str) {
        send(&mut self.0, b'Q', &[sql.as_bytes(), b"\0"].concat());
    }

    fn query(&mut self) -> Vec<u8> {
        self.send("select 1");
        self.until_ready()
    }

    /// Queries one after another until `done`.
    fn until(&mut self, done: impl Fn() -> bool) {
        for _ in 0..20_000 {
            self.query();
            if done() {
                return;
            }
        }
        panic!("not in 20,000 queries");
    }
}

#[test]
fn a_busy_connection_has_a_thread_until_it_is_idle() {
    let (addr, server, _rt) = start(1);
    let mut c = Client::new(addr);
    let answer = c.query();
    assert_eq!(server.own_threads(), 0, "one query is not busy");
    c.until(|| server.own_threads() == 1);
    // It gives it back when its client is silent, and is still served.
    let silent = |server: &Server<_>| {
        for _ in 0..200 {
            if server.own_threads() == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the thread is kept");
    };
    silent(&server);
    assert_eq!(c.query(), answer);
    // And gets one again; several statements in one message are answered in turn.
    c.until(|| server.own_threads() == 1);
    for _ in 0..3 {
        (0..5).for_each(|_| c.send("select 1"));
        (0..5).for_each(|_| assert_eq!(c.until_ready(), answer));
    }
    // Its end gives the thread back too.
    c.until(|| server.own_threads() == 1);
    drop(c);
    silent(&server);
    assert_eq!(Client::new(addr).query(), answer);
}

/// More busy connections than there may be threads: the shared ones serve all.
#[test]
fn none_has_a_thread_while_many_are_busy() {
    let (addr, server, _rt) = start(2);
    let mut few: Vec<Client> = (0..2).map(|_| Client::new(addr)).collect();
    let turn = |clients: &mut [Client]| {
        for c in clients {
            c.query();
        }
        server.own_threads()
    };
    assert!((0..20_000).any(|_| turn(&mut few) == 2));
    let mut third = Client::new(addr);
    few.push(third);
    assert!((0..20_000).any(|_| turn(&mut few) == 0));
    // They stay there, but for one that comes after a pause of the whole process.
    let away = (0..2_000).filter(|_| turn(&mut few) > 0).count();
    assert!(away < 200, "{away} turns with a thread");
    third = few.remove(0);
    assert!((0..20_000).any(|_| turn(&mut few) == 2), "one is silent");
    third.query();
}

/// One whose answers wait for something else, as commits do, stays on the shared threads.
#[test]
fn one_that_waits_for_other_than_its_client_has_no_thread() {
    let (addr, server, _rt) = start(1);
    let mut c = Client::new(addr);
    let mut wait = || {
        c.send("wait");
        c.until_ready();
        server.own_threads()
    };
    assert!((0..500).all(|_| wait() == 0));
    // It has one once it does not wait for a while, and no longer when it waits again.
    c.until(|| server.own_threads() == 1);
    let mut wait = || {
        c.send("wait");
        c.until_ready();
        server.own_threads()
    };
    let gone = (0..20).position(|_| wait() == 0);
    assert!(gone.is_some_and(|n| n < 5), "{gone:?}");
    assert!((0..500).all(|_| wait() == 0));
    let answers = (0..20_000).position(|_| {
        c.query();
        server.own_threads() == 1
    });
    assert!(answers.is_some_and(|n| n >= 60), "{answers:?}");
}

#[test]
fn a_busy_connection_is_ended_as_any_other() {
    let (addr, server, _rt) = start(4);
    let mut c = Client::new(addr);
    c.until(|| server.own_threads() == 1);
    // `Terminate`.
    send(&mut c.0, b'X', b"");
    let mut rest = Vec::new();
    match c.0.read_to_end(&mut rest) {
        Ok(_) => assert!(rest.is_empty()),
        Err(e) => assert_eq!(e.kind(), ErrorKind::ConnectionReset),
    }
    for _ in 0..200 {
        if server.sessions() == 0 && server.own_threads() == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("it is kept");
}

/// Where no thread can be started, here for want of room for its stack, the shared ones serve on.
#[test]
fn one_that_gets_no_thread_is_served_all_the_same() {
    let (addr, server, _rt) = start_with(1, 1 << 47);
    let mut c = Client::new(addr);
    let answer = c.query();
    let asked = (0..2_000).filter(|_| {
        assert_eq!(c.query(), answer);
        server.own_threads() == 1
    });
    // It asks now and then, not at each message.
    let asked = asked.count();
    assert!(asked < 200, "{asked} times");
    assert_eq!(server.sessions(), 1);
}

#[test]
fn none_has_a_thread_where_none_is_allowed() {
    let (addr, server, _rt) = start(0);
    let mut c = Client::new(addr);
    for _ in 0..500 {
        c.query();
    }
    assert_eq!(server.own_threads(), 0);
}

/// One that does not read what it is sent gives its thread back, and gets all of it later.
#[test]
fn a_client_that_does_not_read_keeps_no_thread() {
    let (addr, server, _rt) = start(2);
    let mut c = Client::new(addr);
    assert!((0..20_000).any(|_| {
        c.query();
        server.own_threads() == 1
    }));
    // More answers than the sockets hold.
    const N: usize = 300_000;
    let one = [&b"Q\0\0\0\x0d"[..], b"SELECT 1\0"].concat();
    let mut to = c.0.try_clone().unwrap();
    let sending = std::thread::spawn(move || {
        for _ in 0..N / 1_000 {
            to.write_all(&one.repeat(1_000)).unwrap();
        }
    });
    // It had one until the sockets were full.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(server.own_threads(), 0);
    for _ in 0..N {
        c.until_ready();
    }
    sending.join().unwrap();
}

/// Clients on the server's machine share its cores: more of them may have a thread.
#[test]
fn a_client_on_this_machine_counts_by_the_bound_for_those() {
    let (addr, server, _rt) = start_as(Seats::new(1, 2 << 20).with_near(3));
    let mut clients: Vec<Client> = (0..3).map(|_| Client::new(addr)).collect();
    let mut turn = || {
        for c in &mut clients {
            c.query();
        }
        server.own_threads()
    };
    assert!((0..20_000).any(|_| turn() == 3));
}
