//! Nodes that talk through pipes, on a clock that jumps.
#![allow(dead_code, reason = "each test uses a part")]

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use pscale_rpc::{Accepted, Channel, Dial, Handler, Network, NodeId, Settings, Stream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;

pub const CLUSTER: [u8; 32] = [7; 32];
pub const LIMIT: usize = 1 << 20;

/// Runs `f` on one thread whose clock jumps to the next timer when nothing else is to be done.
pub fn run<T>(f: impl Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build();
    rt.unwrap().block_on(f)
}

pub async fn ms(n: u64) {
    tokio::time::sleep(Duration::from_millis(n)).await;
}

/// Answers each message on a channel with the node's number and the message, and keeps what else
/// it hears.
#[derive(Default)]
pub struct Echo {
    pub node: NodeId,
    pub heard: Mutex<Vec<(NodeId, Bytes)>>,
    pub begun: Mutex<Vec<NodeId>>,
    /// Channels whose peer left.
    pub left: Mutex<usize>,
}

impl Handler for Echo {
    fn message(&self, from: NodeId, msg: Bytes) {
        self.heard.lock().unwrap().push((from, msg));
    }

    fn channel(&self, from: NodeId, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.begun.lock().unwrap().push(from);
        let node = self.node as u8;
        Box::pin(async move {
            while let Ok(Some(m)) = c.recv(LIMIT).await {
                if c.send(&[&[node], &m[..]].concat()).await.is_err() {
                    return;
                }
            }
            c.finish();
        })
    }
}

/// The pipes between the nodes.
#[derive(Clone, Default)]
pub struct Pipes(Arc<Mutex<Wires>>);

#[derive(Default)]
pub struct Wires {
    /// Takes the other end of a pipe to this node.
    pub nodes: BTreeMap<NodeId, UnboundedSender<Box<dyn Stream>>>,
    /// From, to: no pipe can be laid.
    pub cut: Vec<(NodeId, NodeId)>,
    pub dialled: usize,
    /// What serves the pipes that lead to a node.
    pub serving: Vec<(NodeId, AbortHandle)>,
}

impl Pipes {
    pub fn lock(&self) -> MutexGuard<'_, Wires> {
        self.0.lock().unwrap()
    }

    /// Breaks every pipe that leads to `node`.
    pub fn break_to(&self, node: NodeId) {
        for (_, task) in self.lock().serving.extract_if(.., |(n, _)| *n == node) {
            task.abort();
        }
    }
}

pub struct From(pub NodeId, pub Pipes);

impl Dial for From {
    fn dial(
        &self,
        to: NodeId,
    ) -> Pin<Box<dyn Future<Output = io::Result<Box<dyn Stream>>> + Send + '_>> {
        let mut w = self.1.lock();
        w.dialled += 1;
        let r = match w.nodes.get(&to) {
            Some(n) if !w.cut.contains(&(self.0, to)) => {
                let (here, there) = tokio::io::duplex(64 << 10);
                n.send(Box::new(there)).unwrap();
                Ok(Box::new(here) as Box<dyn Stream>)
            }
            _ => Err(io::ErrorKind::ConnectionRefused.into()),
        };
        Box::pin(async { r })
    }
}

/// A node that says who its peers are and trusts each to be who it says.
pub fn start(
    node: NodeId,
    pipes: &Pipes,
    peers: &[NodeId],
    settings: Settings,
    handler: Arc<dyn Handler>,
) -> Arc<Network> {
    start_with(node, pipes, peers, settings, handler, |_| ())
}

/// [`start`] of a node that `also` does something to before anyone has it.
pub fn start_with(
    node: NodeId,
    pipes: &Pipes,
    peers: &[NodeId],
    settings: Settings,
    handler: Arc<dyn Handler>,
    also: impl FnOnce(&mut Network),
) -> Arc<Network> {
    let dial = From(node, pipes.clone());
    let mut net = Network::start(node, CLUSTER, peers.to_vec(), settings, dial, handler);
    also(&mut net);
    let net = Arc::new(net);
    let (tx, mut rx) = unbounded_channel::<Box<dyn Stream>>();
    pipes.lock().nodes.insert(node, tx);
    let serving = Arc::downgrade(&net);
    let pipes = pipes.clone();
    tokio::spawn(async move {
        while let Some(stream) = rx.recv().await {
            let Some(net) = serving.upgrade() else {
                return;
            };
            let proves = Box::new(|_| true);
            let task = tokio::spawn(net.accept(Accepted { stream, proves }));
            pipes.lock().serving.push((node, task.abort_handle()));
        }
    });
    net
}

/// Two nodes, 1 and 2, that are connected.
pub async fn pair(settings: Settings) -> (Pipes, [Arc<Network>; 2], [Arc<Echo>; 2]) {
    let pipes = Pipes::default();
    let echo = |node| {
        Arc::new(Echo {
            node,
            ..Echo::default()
        })
    };
    let echoes = [echo(1), echo(2)];
    let nets = [0, 1].map(|i| {
        let handler = Arc::clone(&echoes[i]);
        start(i as u64 + 1, &pipes, &[1, 2], settings.clone(), handler)
    });
    ms(1000).await;
    assert!(nets[0].is_connected(2) && nets[1].is_connected(1));
    (pipes, nets, echoes)
}
