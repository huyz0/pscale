//! Three nodes over pipes, a database that one of them serves, and clients.
#![allow(dead_code, reason = "each test uses a part")]

#[path = "../../../rpc/tests/common/mod.rs"]
pub mod pipes;

mod db;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bytes::Bytes;
use pscale_relay::{MAX_FIRST, Nodes, Relay, Settings};
use pscale_rpc::{Channel, Handler, Lane, Network, NodeId};
use pscale_wire::scram::Verifier;
use pscale_wire::testkit::{log_in, message};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, split};
use tokio::runtime::Handle;

use db::{Db, World};
use pipes::{Pipes, ms};

/// How a node finds the others.
pub struct Ways {
    world: World,
    network: Arc<OnceLock<Weak<Network>>>,
    lane: Arc<OnceLock<(Handle, Lane)>>,
    laned: Laned,
}

/// How many sessions were opened in a lane, and whether none may be.
#[derive(Clone, Default)]
pub struct Laned(Arc<(AtomicUsize, AtomicBool)>);

impl Laned {
    pub fn count(&self) -> usize {
        self.0.0.load(Relaxed)
    }

    pub fn forbid(&self) {
        self.0.1.store(true, Relaxed);
    }
}

impl Nodes for Ways {
    type Home = ();

    async fn find(&self, _: &str) -> Option<()> {
        Some(())
    }

    async fn serving(&self, (): &()) -> Option<NodeId> {
        self.world.lock().leader
    }

    fn is_still(&self, (): &(), node: NodeId) -> bool {
        self.world.lock().leader == Some(node)
    }

    fn open(&self, node: NodeId) -> Option<Channel> {
        self.network.get()?.upgrade()?.open(node)
    }

    fn lane(&self, _: u32) -> Option<(Handle, Lane)> {
        self.lane.get().cloned()
    }

    fn open_in(&self, lane: Lane, node: NodeId) -> Option<Channel> {
        let Laned(own) = &self.laned;
        let c = self.network.get()?.upgrade()?.open_in(lane, node);
        let c = c.filter(|_| !own.1.load(Relaxed))?;
        own.0.fetch_add(1, Relaxed);
        Some(c)
    }
}

pub struct Host(Arc<Relay<Db, Ways>>);

impl Handler for Host {
    fn message(&self, _: NodeId, _: Bytes) {}

    fn channel(&self, _: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let relay = Arc::clone(&self.0);
        Box::pin(async move {
            if let Ok(Some(first)) = c.recv(MAX_FIRST).await {
                relay.host(c, first).await;
            }
        })
    }
}

pub struct Cluster {
    pub world: World,
    pub laned: Laned,
    pub pipes: Pipes,
    pub relays: Vec<Arc<Relay<Db, Ways>>>,
    networks: Vec<Arc<Network>>,
}

impl Cluster {
    /// Nodes 1, 2 and 3; `leader` serves the database.
    pub async fn new(leader: NodeId) -> Self {
        Self::with(leader, Settings::default().message_budget).await
    }

    /// The same; each has `message_budget` bytes for large messages.
    pub async fn with(leader: NodeId, message_budget: usize) -> Self {
        let (world, pipes) = (World::default(), Pipes::default());
        world.lead(leader);
        let laned = Laned::default();
        let (mut relays, mut networks) = (Vec::new(), Vec::new());
        for node in 1..=3 {
            let (network, lane) = (Arc::<OnceLock<_>>::default(), Arc::<OnceLock<_>>::default());
            let db = Db {
                node,
                world: world.clone(),
                verifier: Verifier::from_password("p", b"constant-salt-16", 16),
            };
            let ways = Ways {
                world: world.clone(),
                network: Arc::clone(&network),
                lane: Arc::clone(&lane),
                laned: laned.clone(),
            };
            let settings = Settings {
                wait: Duration::from_secs(5),
                message_budget,
            };
            let relay = Relay::new(node, vec![3, 1, 2], Arc::new(db), ways, settings);
            let relay = Arc::new(relay);
            let host = Arc::new(Host(Arc::clone(&relay)));
            let set = Default::default();
            let net = pipes::start_with(node, &pipes, &[1, 2, 3], set, host, |net| {
                // Clients of the others are passed on where they are served.
                if node == 1 {
                    let on = Handle::current();
                    let own = net.add_lane(&on);
                    lane.set((on, own)).unwrap();
                }
            });
            network.set(Arc::downgrade(&net)).unwrap();
            relays.push(relay);
            networks.push(net);
        }
        ms(1000).await;
        Cluster {
            world,
            pipes,
            laned,
            relays,
            networks,
        }
    }

    pub fn relay(&self, node: NodeId) -> &Arc<Relay<Db, Ways>> {
        &self.relays[node as usize - 1]
    }

    /// Nobody reaches `node` any more, and it reaches nobody.
    pub fn cut(&self, node: NodeId) {
        for other in 1..=3 {
            self.pipes.lock().cut.extend([(node, other), (other, node)]);
        }
        self.pipes.break_to(node);
        for other in 1..=3 {
            self.pipes.break_to(other);
        }
    }

    pub fn dial(&self, node: NodeId) -> Client {
        let (here, there) = tokio::io::duplex(16 << 10);
        let relay = Arc::clone(self.relay(node));
        let served = tokio::spawn(async move {
            let (r, w) = split(there);
            let _ = relay.serve(r, w, |r, w| Ok((r, w))).await;
        });
        Client {
            io: here,
            got: Vec::new(),
            served,
        }
    }

    /// A client of `node` whose session has begun.
    pub async fn client(&self, node: NodeId) -> Client {
        let mut c = self.dial(node);
        log_in("u", "p", async |input| {
            c.say(&input).await;
            c.part().await
        })
        .await;
        c.got.clear();
        c
    }
}

pub struct Client {
    pub io: DuplexStream,
    got: Vec<u8>,
    pub served: tokio::task::JoinHandle<()>,
}

pub fn query(sql: &str) -> Vec<u8> {
    message(b'Q', &[sql.as_bytes(), &[0]].concat())
}

pub fn parse(name: &str, sql: &str) -> Vec<u8> {
    let b = [
        name.as_bytes(),
        &[0],
        sql.as_bytes(),
        &[0, 0, 1, 0, 0, 0, 23],
    ]
    .concat();
    message(b'P', &b)
}

/// With a NULL for its one parameter.
pub fn bind(name: &str) -> Vec<u8> {
    let rest = [0, 0, 0, 0, 1, 255, 255, 255, 255, 0, 0];
    message(b'B', &[&[0], name.as_bytes(), &rest].concat())
}

pub fn execute() -> Vec<u8> {
    message(b'E', &[0; 5])
}

pub fn sync() -> Vec<u8> {
    message(b'S', &[])
}

/// Statement `name`, bound and run.
pub fn prepared(name: &str) -> Vec<u8> {
    [bind(name), execute(), sync()].concat()
}

/// Each message as its tag, with the word that matters.
fn word(tag: u8, b: &[u8]) -> String {
    let text = |b: &[u8]| {
        String::from_utf8_lossy(b)
            .trim_end_matches('\0')
            .to_string()
    };
    match tag {
        b'Z' => text(b),
        b'C' if b.len() > 1000 => "BIG".into(),
        b'C' => text(b),
        b'E' => {
            let mut fields = b.split(|c| *c == 0);
            text(&fields.find(|f| f.first() == Some(&b'C')).unwrap()[1..])
        }
        t => char::from(t).to_string(),
    }
}

/// The messages that are there whole.
fn messages(mut b: &[u8]) -> Vec<(u8, &[u8])> {
    let mut all = Vec::new();
    while let Some(len) = b.get(1..5) {
        let len = u32::from_be_bytes(len.try_into().unwrap()) as usize;
        let Some(body) = b.get(5..1 + len) else { break };
        all.push((b[0], body));
        b = &b[1 + len..];
    }
    all
}

impl Client {
    pub async fn say(&mut self, bytes: &[u8]) {
        self.io.write_all(bytes).await.unwrap();
    }

    /// The client sends no more, but still reads.
    pub async fn half_close(&mut self) {
        self.io.shutdown().await.unwrap();
    }

    /// The answer to one step of a login.
    pub async fn part(&mut self) -> Vec<u8> {
        // `AuthenticationOk` comes with what the last message brings, and may come alone.
        let mut got = Vec::new();
        loop {
            got.extend(
                self.hear(|m| matches!(m, b'R' | b'Z' | b'E').into(), 1)
                    .await,
            );
            let done = messages(&got)
                .iter()
                .any(|(_, b)| b.starts_with(&[0, 0, 0, 12]));
            if !done || messages(&got).last().is_none_or(|m| m.0 != b'R') {
                return got;
            }
        }
    }

    /// Reads until messages that `counts` make up `n`.
    async fn hear(&mut self, counts: impl Fn(u8) -> usize, n: usize) -> Vec<u8> {
        loop {
            let seen = messages(&self.got);
            if seen.iter().map(|m| counts(m.0)).sum::<usize>() >= n {
                return std::mem::take(&mut self.got);
            }
            if self.io.read_buf(&mut self.got).await.unwrap_or(0) == 0 {
                return std::mem::take(&mut self.got);
            }
        }
    }

    /// What comes up to the `n`th `ReadyForQuery`, or the connection's end.
    pub async fn answers(&mut self, n: usize) -> String {
        let got = self.hear(|m| usize::from(m == b'Z'), n);
        let got = tokio::time::timeout(Duration::from_secs(60), got).await;
        let got = got.expect("an answer");
        let words: Vec<_> = messages(&got).iter().map(|(t, b)| word(*t, b)).collect();
        words.join(" ")
    }

    pub async fn ask(&mut self, bytes: &[u8]) -> String {
        self.say(bytes).await;
        self.answers(1).await
    }

    pub async fn run(&mut self, sql: &str) -> String {
        self.ask(&query(sql)).await
    }
}
