//! What goes between this node's store and its peers'.

use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use pscale_rpc::{Channel, Handler, Network, Refusal, Settings, Tls};
use pscale_store::{Peers, Store};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::task::JoinSet;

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
    own: Sender<Bytes>,
    /// Not held: the network holds the store, and the store this.
    network: OnceLock<Weak<Network>>,
}

impl Links {
    /// The links of `node`, and what it sends itself.
    pub(crate) fn new(node: u64) -> (Arc<Links>, Receiver<Bytes>) {
        let (own, inbox) = channel(OWN);
        let links = Links {
            node,
            own,
            network: OnceLock::new(),
        };
        (Arc::new(links), inbox)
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
}

/// The store's way in.
struct Inbox {
    store: Store,
    said: Mutex<Said>,
}

impl Handler for Inbox {
    fn message(&self, from: u64, msg: Bytes) {
        if self.store.receive(from, msg).is_err() {
            let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
            said.say(&format!("node {from} sent what is no message of the log"));
        }
    }

    /// Nothing is asked of a node yet.
    fn channel(&self, _: u64, _: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async {})
    }
}

/// Connects `store` to the nodes `peers`, on the runtime this is called on, until what it returns
/// is dropped.
pub(crate) fn connect(
    links: &Links,
    mut own: Receiver<Bytes>,
    store: Store,
    peers: Vec<u64>,
    listener: TcpListener,
    tls: Tls,
    cluster: [u8; 32],
) -> (Arc<Network>, JoinSet<()>) {
    let inbox = Arc::new(Inbox {
        store: store.clone(),
        said: Mutex::default(),
    });
    let settings = Settings::default();
    let network = Network::start(
        links.node,
        cluster,
        peers.clone(),
        settings,
        tls.clone(),
        inbox,
    );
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
