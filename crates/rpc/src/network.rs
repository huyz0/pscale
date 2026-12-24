//! A node's connections to all its peers.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::{sleep, timeout};

use crate::channel::Channel;
use crate::conn::{Bounds, Conn, Event, Peer as Role};
use crate::drive::{self, Reader};
use crate::frame::{Kind, put};
use crate::greeting::{self, Greeting, Purpose};
use crate::held::Together;

/// A node of the cluster.
pub type NodeId = u64;

/// What a connection runs over: TCP under TLS, or a test's pipe.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The way to other nodes.
pub trait Dial: Send + Sync + 'static {
    /// Connects to `to`, and has made sure that it is that node.
    fn dial(&self, to: NodeId) -> Boxed<'_, io::Result<Box<dyn Stream>>>;
}

/// A connection that a peer opened.
pub struct Accepted {
    /// Its bytes.
    pub stream: Box<dyn Stream>,
    /// Whether the peer has proved to be this node.
    pub proves: Box<dyn Fn(NodeId) -> bool + Send>,
}

/// What a node does with what its peers send.
pub trait Handler: Send + Sync + 'static {
    /// A message. It holds up what comes after it from the same peer, so it must not take long.
    fn message(&self, from: NodeId, msg: Bytes);
    /// The peer opened a channel; the future runs as a task of its own. It is not ended when the
    /// peer lets go: [`Channel::gone`] tells it.
    fn channel(&self, from: NodeId, channel: Channel) -> Boxed<'static, ()>;
}

/// How a network runs.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Bytes of messages that may wait for one peer; more are dropped. 32 MiB.
    pub queue_bytes: usize,
    /// The longest message. 1 GiB: the largest transaction is one.
    pub message_bytes: usize,
    /// Channels one peer may have open. 65,536.
    pub channels: usize,
    /// Bytes from one peer's channels that wait to be taken; a channel that brings more is ended.
    /// 256 MiB.
    pub inbox_bytes: usize,
    /// A peer silent for this long is gone. 10 s.
    pub silence: Duration,
    /// Between two attempts to reach a peer. 200 ms.
    pub retry: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            queue_bytes: 32 << 20,
            message_bytes: 1 << 30,
            channels: 1 << 16,
            inbox_bytes: 256 << 20,
            silence: Duration::from_secs(10),
            retry: Duration::from_millis(200),
        }
    }
}

/// Why two nodes do not talk.
#[derive(Debug)]
pub enum Refusal {
    /// The connection broke before both had greeted.
    Io(io::Error),
    /// This node refused the peer, and told it why.
    Here(&'static str),
    /// The peer refused this node.
    There(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Io(e) => write!(f, "{e}"),
            Refusal::Here(why) => write!(f, "refused: {why}"),
            Refusal::There(why) => write!(f, "refused by it: {why}"),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<io::Error> for Refusal {
    fn from(e: io::Error) -> Self {
        Refusal::Io(e)
    }
}

/// Connections to a peer by purpose, while they are there.
type Links = Mutex<BTreeMap<u8, Arc<Conn>>>;

/// Connections to every peer whose tasks run on a runtime of their own ([`Network::add_lane`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lane(u8);

#[derive(Default)]
struct Peer {
    links: Links,
    /// What is held of the connections to it, and of its own.
    held: [Arc<Together>; 2],
    /// Why it was last not reached.
    refusal: Mutex<Option<String>>,
}

impl Peer {
    fn link(&self, p: Purpose) -> Option<Arc<Conn>> {
        lock(&self.links).get(&p.number()).cloned()
    }
}

struct Shared {
    me: NodeId,
    cluster: [u8; 32],
    settings: Settings,
    peers: BTreeMap<NodeId, Peer>,
    /// The connections that peers opened, one for each and purpose.
    accepted: Mutex<BTreeMap<(NodeId, u8), Arc<Conn>>>,
    handler: Arc<dyn Handler>,
    dial: Box<dyn Dial>,
    /// Whether a frame waits for something to go along with.
    late: Arc<AtomicBool>,
}

/// A node's connections to its peers, kept up for as long as it exists.
pub struct Network {
    shared: Arc<Shared>,
    tasks: Vec<AbortHandle>,
    lanes: u8,
    /// Dropped with the network.
    open: watch::Sender<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Network {
    /// Starts to connect to each of `peers`, on the runtime this is called on. `cluster` is what
    /// only nodes of this cluster know, and the same on all of them. It is sent to whoever has a peer's
    /// certificate, so it is derived from the cluster's key, never the key itself.
    pub fn start(
        me: NodeId,
        cluster: [u8; 32],
        peers: impl IntoIterator<Item = NodeId>,
        settings: Settings,
        dial: impl Dial,
        handler: Arc<dyn Handler>,
    ) -> Self {
        let peers = peers.into_iter().filter(|p| *p != me);
        let shared = Arc::new(Shared {
            me,
            cluster,
            settings,
            peers: peers.map(|p| (p, Peer::default())).collect(),
            accepted: Mutex::default(),
            handler,
            dial: Box::new(dial),
            late: Arc::default(),
        });
        let mut tasks = Vec::new();
        for &to in shared.peers.keys() {
            for purpose in [Purpose::Messages, Purpose::Channels] {
                let keep = Arc::clone(&shared).keep_up(to, purpose);
                tasks.push(tokio::spawn(keep).abort_handle());
            }
        }
        Self {
            shared,
            tasks,
            lanes: 0,
            open: watch::Sender::new(()),
        }
    }

    /// Connects to each peer once more, by tasks on `on`: a task there that uses channels of this lane
    /// wakes no other thread, nor does another wake it.
    ///
    /// # Panics
    ///
    /// If there are 32 already.
    pub fn add_lane(&mut self, on: &Handle) -> Lane {
        let lane = Lane(self.lanes);
        assert!(lane.0 < greeting::LANES, "too many lanes");
        self.lanes += 1;
        for &to in self.shared.peers.keys() {
            let keep = Arc::clone(&self.shared).keep_up(to, Purpose::Lane(lane.0));
            self.tasks.push(on.spawn(keep).abort_handle());
        }
        lane
    }

    /// Sends `msg` to `to` if there is a connection that is not behind; it may be lost anyway.
    /// False if it was dropped here.
    pub fn message(&self, to: NodeId, msg: &[u8]) -> bool {
        self.queue(to, msg, false)
    }

    /// [`Network::message`] of one that nobody waits for: it goes along with the next one, or at the
    /// next [`Network::push`].
    pub fn message_later(&self, to: NodeId, msg: &[u8]) -> bool {
        self.queue(to, msg, true)
    }

    fn queue(&self, to: NodeId, msg: &[u8], later: bool) -> bool {
        let link = |p: &Peer| p.link(Purpose::Messages);
        let conn = self.shared.peers.get(&to).and_then(link);
        conn.is_some_and(|c| c.message(msg, later))
    }

    /// Sends what waits for something to go along with. To be called every few milliseconds: it
    /// costs next to nothing if there is no such thing.
    pub fn push(&self) {
        if !self.shared.late.swap(false, Ordering::Acquire) {
            return;
        }
        for p in self.shared.peers.values() {
            lock(&p.links).values().for_each(|c| c.push());
        }
    }

    /// Opens a channel to `to`, none if it is not connected.
    pub fn open(&self, to: NodeId) -> Option<Channel> {
        self.open_by(Purpose::Channels, to)
    }

    /// The same, in a lane.
    pub fn open_in(&self, lane: Lane, to: NodeId) -> Option<Channel> {
        self.open_by(Purpose::Lane(lane.0), to)
    }

    fn open_by(&self, purpose: Purpose, to: NodeId) -> Option<Channel> {
        let conn = self.shared.peers.get(&to)?.link(purpose)?;
        let id = conn.open()?;
        Some(Channel::new(conn, id))
    }

    /// Whether channels to `to` can be opened.
    pub fn is_connected(&self, to: NodeId) -> bool {
        let peer = self.shared.peers.get(&to);
        peer.is_some_and(|p| p.link(Purpose::Channels).is_some())
    }

    /// Why the last attempt to reach `to` failed, if it is not connected.
    pub fn why_not(&self, to: NodeId) -> Option<String> {
        lock(&self.shared.peers.get(&to)?.refusal).clone()
    }

    /// Serves a connection that a peer opened, until it ends or the network is dropped, which the
    /// future does not hinder.
    pub fn accept(&self, a: Accepted) -> impl Future<Output = Refusal> + Send + use<> {
        let shared = Arc::clone(&self.shared);
        let mut open = self.open.subscribe();
        async move {
            tokio::select! {
                e = shared.accept(a) => e,
                // Nothing is ever sent: the sender is dropped.
                _ = open.changed() => Refusal::Here(greeting::CLOSED),
            }
        }
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.tasks.iter().for_each(AbortHandle::abort);
    }
}

async fn write_frame(io: &mut (impl AsyncWrite + Unpin), k: Kind, b: &[u8]) -> io::Result<()> {
    let mut out = Vec::new();
    put(&mut out, k, 0, b);
    io.write_all(&out).await?;
    io.flush().await
}

impl Shared {
    fn conn(&self, with: NodeId, peer: Role) -> Arc<Conn> {
        let s = &self.settings;
        let bounds = Bounds {
            queue: s.queue_bytes,
            message: s.message_bytes,
            channels: s.channels,
            inbox: s.inbox_bytes,
        };
        // Who opens channels here is no reason to open none there.
        let held = &self.peers[&with].held[usize::from(peer != Role::Answers)];
        Conn::new(bounds, peer, Arc::clone(held), Arc::clone(&self.late))
    }

    async fn keep_up(self: Arc<Self>, to: NodeId, purpose: Purpose) {
        let peer = &self.peers[&to];
        loop {
            let why = match self.connect(to, purpose).await {
                Ok((conn, reader, writer)) => {
                    lock(&peer.links).insert(purpose.number(), Arc::clone(&conn));
                    *lock(&peer.refusal) = None;
                    let silence = self.settings.silence;
                    let e = drive::run(&conn, reader, writer, silence, |_| {}).await;
                    lock(&peer.links).remove(&purpose.number());
                    e.into()
                }
                Err(e) => e,
            };
            *lock(&peer.refusal) = Some(why.to_string());
            sleep(self.settings.retry).await;
        }
    }

    async fn connect(
        &self,
        to: NodeId,
        purpose: Purpose,
    ) -> Result<
        (
            Arc<Conn>,
            Reader<impl AsyncRead + Unpin + use<>>,
            impl AsyncWrite + Send + Unpin + use<>,
        ),
        Refusal,
    > {
        let greet = async {
            let (reader, mut writer) = tokio::io::split(self.dial.dial(to).await?);
            let mut reader = Reader::new(reader);
            let mine = Greeting {
                purpose,
                from: self.me,
                to,
                cluster: self.cluster,
            };
            write_frame(&mut writer, Kind::Greeting, &mine.encode()).await?;
            let (h, payload) = reader.next().await?;
            match (h.kind, Greeting::decode(&payload)) {
                (Kind::Greeting, Some(g))
                    if (g.from, g.to, g.cluster) == (to, self.me, self.cluster) =>
                {
                    Ok((self.conn(to, Role::Answers), reader, writer))
                }
                (Kind::Refused, _) => {
                    let why = String::from_utf8_lossy(&payload[..payload.len().min(200)]);
                    Err(Refusal::There(why.into_owned()))
                }
                _ => Err(Refusal::Here(greeting::NOT_PSCALE)),
            }
        };
        let greeted = timeout(self.settings.silence, greet).await;
        greeted.unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut).into()))
    }

    /// Whom a greeting comes from, or why it is refused.
    fn check(&self, h: Kind, payload: &[u8], a: &Accepted) -> Result<Greeting, &'static str> {
        let g = Greeting::decode(payload).filter(|_| h == Kind::Greeting);
        let g = g.ok_or(greeting::NOT_PSCALE)?;
        if !(a.proves)(g.from) {
            return Err(greeting::NOT_ITSELF);
        }
        // Before the names: another file gives other nodes the same ones.
        if g.cluster != self.cluster {
            return Err(greeting::OTHER_CLUSTER);
        }
        if g.to != self.me {
            return Err(greeting::OTHER_NODE);
        }
        if !self.peers.contains_key(&g.from) {
            return Err(greeting::UNKNOWN);
        }
        Ok(g)
    }

    async fn accept(self: Arc<Self>, mut a: Accepted) -> Refusal {
        let greet = async {
            let (h, payload) = Reader::new(&mut a.stream).next().await?;
            // It says nothing more before it has an answer, so the reader took no more than this.
            let g = match self.check(h.kind, &payload, &a) {
                Ok(g) => g,
                Err(why) => {
                    write_frame(&mut a.stream, Kind::Refused, why.as_bytes()).await?;
                    return Err(Refusal::Here(why));
                }
            };
            let mine = Greeting {
                from: self.me,
                to: g.from,
                ..g
            };
            write_frame(&mut a.stream, Kind::Greeting, &mine.encode()).await?;
            Ok(g)
        };
        let greeted = timeout(self.settings.silence, greet).await;
        let g = match greeted {
            Ok(Ok(g)) => g,
            Ok(Err(e)) => return e,
            Err(_) => return io::Error::from(io::ErrorKind::TimedOut).into(),
        };
        let conn = self.conn(
            g.from,
            match g.purpose {
                Purpose::Messages => Role::SendsMessages,
                Purpose::Channels | Purpose::Lane(_) => Role::OpensChannels,
            },
        );
        // The peer dials again only once it gave the last one up.
        let key = (g.from, g.purpose.number());
        if let Some(old) = lock(&self.accepted).insert(key, Arc::clone(&conn)) {
            old.stop.notify_one();
        }
        let (reader, writer) = tokio::io::split(a.stream);
        let on = |e| match e {
            Event::Message(m) => self.handler.message(g.from, m),
            Event::Opened(id) => {
                let channel = Channel::new(Arc::clone(&conn), id);
                tokio::spawn(self.handler.channel(g.from, channel));
            }
            Event::None => {}
        };
        let silence = self.settings.silence;
        let reader = Reader::new(reader);
        let end = drive::run(&conn, reader, writer, silence, on).await;
        let mut accepted = lock(&self.accepted);
        if accepted.get(&key).is_some_and(|c| Arc::ptr_eq(c, &conn)) {
            accepted.remove(&key);
        }
        end.into()
    }
}
