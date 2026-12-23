//! Starting a node and running it.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;

use pscale_gateway::Gateway;
use pscale_relay::{MAX_NODES, Relay};
use pscale_rpc::{Network, Tls};
use pscale_store::{Cluster, GroupSettings, Keys, Store};
use pscale_txlog::{ConfigClient, GroupId};
use pscale_wire::Server;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::JoinSet;

use crate::clock::{SystemClock, Uptime};
use crate::keys::random;
use crate::links::{self, Links, Ways};
use crate::opened::{Opened, Secrets, proof};
use crate::said::Said;
use crate::threads::{State, lock, maintain, tick};
use crate::{Config, Error, Membership};

/// Between two looks whether this node leads.
const LOOK: Duration = Duration::from_millis(100);
/// The group that holds the directory of databases.
const DIRECTORY: GroupId = 1;

/// Says each time that this node comes to serve the databases. Makes database `name` the first time,
/// unless another did.
async fn when_leading(gateway: Arc<Gateway>, store: Store, name: String) {
    let (mut said, mut made, mut served) = (Said::default(), false, false);
    loop {
        let serves = store.serves();
        if serves && !served {
            Said::default().say("this node serves the databases now");
        }
        served = serves;
        if serves && !made {
            match gateway.ensure_database(&name).await {
                Ok(()) => made = true,
                Err(e) => said.say(&format!("database {name} is not there yet: {e}")),
            }
        }
        tokio::time::sleep(LOOK).await;
    }
}

/// The runtime a node's sessions run on: parsing and planning recurse, so its threads have the
/// stack that takes.
pub fn runtime(threads: Option<usize>) -> io::Result<Runtime> {
    let mut b = Builder::new_multi_thread();
    if let Some(n) = threads {
        b.worker_threads(n);
    }
    b.thread_stack_size(pscale_sql::STACK_BYTES)
        .thread_name("pscale")
        .enable_all()
        .build()
}

/// A node that serves. Dropping it stops its clock and its links to others, not its sessions: those
/// end with the runtime.
pub struct Node {
    address: SocketAddr,
    threads: Vec<JoinHandle<()>>,
    state: Arc<State>,
    /// The group that holds the databases.
    store: Option<Store>,
    _network: Option<Arc<Network>>,
    _tasks: JoinSet<()>,
}

impl Node {
    /// Opens the data, listens and serves, on the runtime this is called on.
    pub async fn start(config: Config) -> Result<Node, Error> {
        // Refused before anything is written.
        let listener = TcpListener::bind(&config.listen).await?;
        let mut node = Node {
            address: listener.local_addr()?,
            threads: Vec::new(),
            state: Arc::default(),
            store: None,
            _network: None,
            _tasks: JoinSet::new(),
        };
        match config.cluster.clone() {
            None => node.alone(config, listener).await?,
            Some(c) => node.among(config, listener, c).await?,
        }
        Ok(node)
    }

    /// Serves as the only node.
    async fn alone(&mut self, config: Config, listener: TcpListener) -> Result<(), Error> {
        let mut o = Opened::open(&config, &[DIRECTORY]).await?;
        let files = o.files.remove(&DIRECTORY);
        let secrets = Secrets::of(&config, &o.key);
        let with_files = files.is_some();
        let keys = Keys::new(o.key);
        let store = match files {
            Some(files) => Store::open_with_files(o.disk, keys, SystemClock, o.settings, files),
            None => Store::open(o.disk, keys, SystemClock, o.settings),
        };
        let store = store.map_err(Error::Log)?;
        let gateway = secrets.gateway(store.clone(), config.sql);
        // Before the first commit: the log's clock moves only with the ticks.
        self.run(store.clone(), &gateway)?;
        if with_files {
            self.keep_files(store)?;
        }
        let made = gateway.ensure_database(&config.database).await;
        made.map_err(Error::Catalog)?;
        tokio::spawn(Server::new(gateway).run(listener));
        Ok(())
    }

    /// Serves as one of several. The nodes elect leaders by themselves; a client's session runs at
    /// the one that leads, whichever it is connected to.
    async fn among(
        &mut self,
        config: Config,
        listener: TcpListener,
        c: Membership,
    ) -> Result<(), Error> {
        let bad = |e: String| io::Error::new(io::ErrorKind::InvalidInput, e);
        let place = c.file.nodes.get(&c.node);
        let place = place.ok_or_else(|| bad(format!("the cluster file has no node {}", c.node)))?;
        if c.file.nodes.len() > MAX_NODES {
            return Err(bad(format!("a cluster has at most {MAX_NODES} nodes")).into());
        }
        let mine = c.file.groups.iter().filter(|(_, v)| v.contains(&c.node));
        let mine: Vec<_> = mine.map(|(g, v)| (*g, v.clone())).collect();
        let ids: Vec<GroupId> = mine.iter().map(|(g, _)| *g).collect();
        if !ids.contains(&DIRECTORY) {
            let e = format!("node {} must be one of group {DIRECTORY}'s", c.node);
            return Err(bad(e).into());
        }
        let addresses = c.file.nodes.iter().map(|(n, p)| (*n, p.address.clone()));
        let tls: Tls = links::tls(&c.certificates, addresses.collect())?;
        let peers = TcpListener::bind(c.listen.as_ref().unwrap_or(&place.address)).await?;
        let mut o = Opened::open(&config, &ids).await?;
        o.settings.seed = random() as u64;
        let secrets = Secrets::of(&config, &o.key);
        let proof = proof(&o.key, &c.file, config.objects.as_ref());
        // Any group's way to the object store is the node's.
        let blob = o.files.values().next();
        let blob = blob.map(|f| f.shared.storage.blob.clone());
        let config_records = blob.map(|blob| {
            let nonce = random() as u64;
            ConfigClient::new(blob, o.key.cluster(), o.key.config_records(), c.node, nonce)
        });
        let with_files = config_records.is_some();
        let groups = mine.into_iter().map(|(id, voters)| GroupSettings {
            id,
            voters,
            files: o.files.remove(&id),
        });
        let (links, own) = Links::new(c.node);
        let cluster = Cluster {
            node: c.node,
            uptime: Box::new(Uptime),
            peers: links.clone(),
        };
        let store = Store::join(
            o.disk,
            Keys::new(o.key),
            SystemClock,
            o.settings,
            groups.collect(),
            cluster,
        );
        let store = store.map_err(Error::Log)?;
        let group = |id| store.group(id).expect("one of its groups");
        let gateway = Arc::new(secrets.gateway(group(DIRECTORY), config.sql));
        let ways = Ways {
            links: links.clone(),
            store: group(DIRECTORY),
        };
        let nodes: Vec<_> = c.file.nodes.keys().copied().collect();
        let serve = pscale_relay::Settings::default();
        let relay = Relay::new(c.node, nodes.clone(), Arc::clone(&gateway), ways, serve);
        let relay = Arc::new(relay);
        let (network, tasks) = links::connect(
            (&links, own),
            store.clone(),
            Arc::clone(&relay),
            nodes.into_iter().filter(|n| *n != c.node).collect(),
            peers,
            tls,
            proof,
        );
        (self._network, self._tasks) = (Some(network), tasks);
        if let Some(client) = config_records {
            let store = store.clone();
            self._tasks.spawn(async move {
                let mut said = Said::default();
                let failed = |e| said.say(&format!("a group's config record: {e}"));
                store.keep_config(client, failed).await;
            });
        }
        self.run(store.clone(), &gateway)?;
        if with_files {
            ids.into_iter()
                .try_for_each(|id| self.keep_files(group(id)))?;
        }
        let first = when_leading(Arc::clone(&gateway), group(DIRECTORY), config.database);
        self._tasks.spawn(first);
        tokio::spawn(pscale_wire::listen(listener, move |stream| {
            let relay = Arc::clone(&relay);
            async move {
                stream.set_nodelay(true)?;
                let (from, to) = stream.into_split();
                relay.serve(from, to).await
            }
        }));
        Ok(())
    }

    /// Starts the clock.
    fn run(&mut self, store: Store, gateway: &Gateway) -> io::Result<()> {
        self.store = store.group(DIRECTORY);
        let ticker = tick(store, gateway.deadlines(), Arc::clone(&self.state))?;
        self.threads.push(ticker);
        Ok(())
    }

    /// Starts the work on `store`'s files.
    fn keep_files(&mut self, store: Store) -> io::Result<()> {
        let keeper = maintain(store, Handle::current(), Arc::clone(&self.state))?;
        self.threads.push(keeper);
        Ok(())
    }

    /// Whether sessions run here now: a server of several nodes has one that does, or none for a
    /// moment.
    pub fn serves(&self) -> bool {
        self.store.as_ref().is_some_and(Store::serves)
    }

    /// Where it listens for clients.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Waits for the store to stop, and says why. The process must end then: what was not
    /// written is unknown until a restart reads the log.
    pub async fn stopped(&self) -> Error {
        loop {
            let failed = *lock(&self.state.failed);
            if let Some(e) = failed {
                return Error::Stopped(e);
            }
            self.state.wake.notified().await;
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Relaxed);
        self.state.halt.send_replace(true);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
