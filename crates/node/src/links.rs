//! What goes between this node's store and its peers'.

use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use pscale_gateway::Gateway;
use pscale_relay::{KINDS, MAX_FIRST, Relay};
use pscale_rpc::{Channel, Handler, Lane, Network, Refusal, Settings, Tls};
use pscale_store::{Later, PART, Peers, Pipe, Store};
use pscale_txlog::GroupId;
use pscale_wire::{Watch, watched};
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::task::JoinSet;

use crate::guide::{Guide, Ways};
use crate::pipes::Line;
use crate::said::Said;

/// Messages to itself that may wait; more are lost, as they would be on a full link.
const OWN: usize = 1_024;
/// Between two looks at which peers are missed.
const LOOK: Duration = Duration::from_secs(1);
/// After a connection could not be taken, for want of descriptors say.
const REST: Duration = Duration::from_millis(100);

/// The store's way out.
pub(crate) struct Links {
    node: u64,
    /// The other nodes.
    peers: Vec<u64>,
    own: Sender<Bytes>,
    /// Not held: the network holds the store, and the store this.
    network: OnceLock<Weak<Network>>,
    /// Nor is it, which holds this.
    guide: OnceLock<Weak<Guide>>,
    /// Where clients are passed on to other nodes.
    lanes: OnceLock<Vec<(Handle, Lane)>>,
    /// Messages from transactions here to their parts on other nodes.
    asked: Arc<AtomicU64>,
}

impl Links {
    /// The links of `node` to its `peers`, and what it sends itself.
    pub(crate) fn new(node: u64, peers: Vec<u64>) -> (Arc<Links>, Receiver<Bytes>) {
        let (own, inbox) = channel(OWN);
        let links = Links {
            node,
            peers,
            own,
            network: OnceLock::new(),
            guide: OnceLock::new(),
            lanes: OnceLock::new(),
            asked: Arc::default(),
        };
        (Arc::new(links), inbox)
    }

    /// Has `send` send to who serves `group`, or to each of its voters while that is not known here.
    fn leading(&self, group: GroupId, send: impl Fn(u64)) {
        if let Some(guide) = self.guide.get().and_then(Weak::upgrade) {
            match guide.known(group) {
                Some(n) => send(n),
                None => guide.voters(group).iter().for_each(|n| send(*n)),
            }
        }
    }

    /// The node whose links these are.
    pub(crate) fn node(&self) -> u64 {
        self.node
    }

    /// A channel to `node`, if it is reached.
    pub(crate) fn open(&self, node: u64) -> Option<Channel> {
        self.network.get()?.upgrade()?.open(node)
    }

    /// The same in `lane`.
    pub(crate) fn open_in(&self, lane: Lane, node: u64) -> Option<Channel> {
        self.network.get()?.upgrade()?.open_in(lane, node)
    }

    /// How many messages went from transactions here to their parts on other nodes.
    pub(crate) fn asked(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.asked)
    }

    /// Where client `pid` is passed on.
    pub(crate) fn lane(&self, pid: u32) -> Option<(Handle, Lane)> {
        let lanes = self.lanes.get()?;
        lanes.get(pid as usize % lanes.len().max(1)).cloned()
    }
}

impl Peers for Links {
    fn send(&self, to: u64, message: &[u8]) {
        if to == self.node {
            let _ = self.own.try_send(Bytes::copy_from_slice(message));
        } else if let Some(n) = self.network.get().and_then(Weak::upgrade) {
            n.message(to, message);
        }
    }

    fn send_later(&self, to: u64, message: &[u8]) {
        match self.network.get().and_then(Weak::upgrade) {
            Some(n) if to != self.node => drop(n.message_later(to, message)),
            _ => self.send(to, message),
        }
    }

    fn push(&self) {
        if let Some(n) = self.network.get().and_then(Weak::upgrade) {
            n.push();
        }
    }

    fn tell(&self, group: GroupId, message: &[u8]) {
        self.leading(group, |n| self.send(n, message));
    }

    fn tell_later(&self, group: GroupId, message: &[u8]) {
        self.leading(group, |n| self.send_later(n, message));
    }

    fn tell_all(&self, message: &[u8]) {
        self.peers.iter().for_each(|n| self.send(*n, message));
    }

    fn open(&self, to: Option<u64>, group: GroupId) -> Later<'_, Option<Box<dyn Pipe>>> {
        Box::pin(async move {
            let to = match to {
                Some(n) => n,
                None => {
                    let guide = self.guide.get()?.upgrade()?;
                    match guide.known(group) {
                        Some(n) => n,
                        None => guide.serving(group).await?,
                    }
                }
            };
            let line = Line::new(Links::open(self, to)?, Arc::clone(&self.asked));
            let line = line.to(to, self.network.get()?);
            Some(Box::new(line) as Box<dyn Pipe>)
        })
    }
}

/// The first byte of the question which fragments of plans a node runs ([`Store::fragments`]). A node of before
/// there were any does not know it, and lets go of the channel.
const FRAGMENTS: u8 = 0xfd;
/// How long it has to say so.
const SAY: Duration = Duration::from_secs(1);

/// What the node at the other end of `c` says to [`FRAGMENTS`]: 0 if it does not know the question. None if
/// it says nothing in time.
pub(crate) async fn fragments(c: Channel) -> Option<u32> {
    let said = async {
        c.send(&[FRAGMENTS]).await.ok()?;
        let said = c.recv(4).await.ok()??;
        c.finish();
        Some(u32::from_le_bytes((&said[..]).try_into().ok()?))
    };
    let said = tokio::time::timeout(SAY, said).await.ok()?;
    Some(said.unwrap_or(0))
}

/// The answer to [`FRAGMENTS`].
async fn tell_fragments(version: u32, c: Channel) {
    if c.send(&version.to_le_bytes()).await.is_ok() {
        c.finish();
        c.gone().await;
    }
}

/// The store's way in.
struct Inbox {
    store: Store,
    said: Mutex<Said>,
    clients: Arc<Clients>,
}

/// Serves clients of this node and of others, and other nodes' questions.
pub(crate) struct Clients {
    pub(crate) relay: Arc<Relay<Gateway, Ways>>,
    pub(crate) gateway: Arc<Gateway>,
    pub(crate) guide: Arc<Guide>,
    /// Told of the threads that run clients' sessions.
    pub(crate) watch: Arc<Watch>,
}

impl Handler for Inbox {
    fn message(&self, from: u64, msg: Bytes) {
        if self.store.receive(from, msg).is_err() {
            let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
            said.say(&format!("node {from} sent what is no message of the log"));
        }
    }

    fn channel(&self, _: u64, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let (to, store) = (Arc::clone(&self.clients), self.store.clone());
        Box::pin(async move {
            let Ok(Some(first)) = c.recv(MAX_FIRST).await else {
                return;
            };
            if first.first() == Some(&PART) {
                store.serve_part(first, Line::new(c, Arc::default())).await;
            } else if first[..] == [FRAGMENTS] {
                tell_fragments(store.fragments(), c).await;
            } else if first.first().is_some_and(|b| *b >= KINDS) {
                let databases = to.gateway.databases();
                to.guide.answer(databases, c, first).await;
            } else {
                watched(&*to.watch, to.relay.host(c, first)).await;
            }
        })
    }
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;

/// Connects `store` and `clients` to the nodes `peers`, on the runtime this is called on and by a lane on
/// each of `lanes`, until what it returns is dropped.
pub(crate) fn connect(
    (links, mut own): (&Links, Receiver<Bytes>),
    lanes: Vec<Handle>,
    store: Store,
    clients: Arc<Clients>,
    listener: TcpListener,
    tls: Tls,
    cluster: [u8; 32],
) -> (Arc<Network>, JoinSet<()>) {
    let peers = links.peers.clone();
    let _ = links.guide.set(Arc::downgrade(&clients.guide));
    let inbox = Arc::new(Inbox {
        store: store.clone(),
        said: Mutex::default(),
        clients,
    });
    let settings = Settings::default();
    let mut network = Network::start(
        links.node,
        cluster,
        peers.clone(),
        settings,
        tls.clone(),
        inbox,
    );
    let lanes = lanes.into_iter().map(|on| {
        let lane = network.add_lane(&on);
        (on, lane)
    });
    let _ = links.lanes.set(lanes.collect());
    let network = Arc::new(network);
    let _ = links.network.set(Arc::downgrade(&network));
    let mut tasks = JoinSet::new();
    let node = links.node;
    tasks.spawn(async move {
        while let Some(m) = own.recv().await {
            // It is this node's own.
            let _ = store.receive(node, m);
        }
    });
    tasks.spawn(accept(Arc::downgrade(&network), listener, tls));
    tasks.spawn(report(Arc::downgrade(&network), peers));
    (network, tasks)
}

/// Takes in the peers that connect.
async fn accept(network: Weak<Network>, listener: TcpListener, tls: Tls) {
    // By a reason that this node gives, of which there are few: a stranger must not fill the log.
    let said = Arc::<Mutex<BTreeMap<&str, Said>>>::default();
    loop {
        let tcp = match listener.accept().await {
            Ok((tcp, _)) => tcp,
            Err(_) => {
                tokio::time::sleep(REST).await;
                continue;
            }
        };
        let (network, tls, said) = (network.clone(), tls.clone(), Arc::clone(&said));
        tokio::spawn(async move {
            let why = match tls.accept(tcp).await {
                Err(_) => "without a certificate of the cluster that is valid now",
                Ok(a) => {
                    let Some(serving) = network.upgrade().map(|n| n.accept(a)) else {
                        return;
                    };
                    match serving.await {
                        Refusal::Here(why) => why,
                        // It went, or it says itself what it did not like.
                        Refusal::Io(_) | Refusal::There(_) => return,
                    }
                }
            };
            if network.strong_count() == 0 {
                // This node stops.
                return;
            }
            let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
            let e = format!("a peer was refused: {why}");
            said.entry(why).or_default().say(&e);
        });
    }
}

/// Says which peers are missed, and why.
async fn report(network: Weak<Network>, peers: Vec<u64>) {
    let mut said: Vec<_> = peers.into_iter().map(|p| (p, Said::default())).collect();
    loop {
        tokio::time::sleep(LOOK).await;
        let Some(network) = network.upgrade() else {
            return;
        };
        for (p, said) in &mut said {
            if !network.is_connected(*p)
                && let Some(why) = network.why_not(*p)
            {
                said.say(&format!("node {p} is not reached: {why}"));
            }
        }
    }
}

/// A certificate, its key and the authority's as TLS needs them.
pub(crate) fn tls(pem: &crate::Certificates, addresses: BTreeMap<u64, String>) -> io::Result<Tls> {
    let (cert, key, ca) = (&pem.own, &pem.key, &pem.authority);
    let tls = Tls::new(cert.as_bytes(), key.as_bytes(), ca.as_bytes(), addresses);
    tls.map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}
