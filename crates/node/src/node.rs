//! Starting a node and running it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use std::{io, thread};

use pscale_exec::ops::{Helpers, Pool};
use pscale_gateway::{DIRECTORY, Databases, Gateway, Ran};
use pscale_relay::{MAX_NODES, Relay};
use pscale_rpc::{Network, Tls};
use pscale_store::{Cluster, GroupSettings, Keys, Store, blocking};
use pscale_txlog::{ConfigClient, GroupId};
use pscale_wire::{Seats, Server};
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::JoinSet;

use crate::clock::{SystemClock, Uptime};
use crate::guide::{Directory, Guide, Ways};
use crate::keys::random;
use crate::links::{self, Clients, Links};
use crate::opened::{Opened, Secrets, proof};
use crate::said::Said;
use crate::threads::{State, close_idle, help, lock, maintain, pass_on, tick, watch};
use crate::{Config, Error, Membership};

/// Busy sessions that have a thread of their own, for each core.
const OWN_FOR_EACH_CORE: usize = 2;
/// As many times more where the clients are on this machine, whose cores they share.
const OWN_FOR_NEAR: usize = 8;
/// And in all.
pub(crate) const MOST_OWN: usize = 512;

/// Between two looks whether this node leads.
const LOOK: Duration = Duration::from_millis(100);

/// How many of a node's cores have one thread that passes clients on to other nodes, of which each has
/// a connection to every other node.
const CORES_A_LANE: usize = 4;
/// The most such threads.
const MOST_LANES: usize = 32;
/// The most connections of all of them that a node opens, unless it has more peers.
const LANES_LINKS: usize = 512;

/// How many threads pass clients on, on a node of so many `cores` with so many `peers`.
fn lanes_of(cores: usize, peers: usize) -> usize {
    let most = MOST_LANES.min(LANES_LINKS / peers.max(1)).max(1);
    (cores / CORES_A_LANE).clamp(1, most)
}

/// The threads that busy sessions of clients of this node have of their own.
fn seats(own: Option<usize>, pool: &Pool) -> Arc<Seats> {
    let most = own.unwrap_or(OWN_FOR_EACH_CORE * pool.cores());
    let near = most.saturating_mul(OWN_FOR_NEAR).min(MOST_OWN);
    let seats = Seats::new(most.min(MOST_OWN), pscale_sql::STACK_BYTES);
    Arc::new(seats.with_near(near))
}

/// Says each time that this node comes to serve the databases of group `id`, `store`. If that is the
/// directory's, makes database `name` the first time, unless another did.
async fn when_leading(gateway: Arc<Gateway>, id: GroupId, store: Store, name: String) {
    let (mut said, mut made, mut served) = (Said::default(), id != DIRECTORY, false);
    loop {
        let serves = store.serves();
        if serves && !served {
            Said::default().say(&format!("this node serves the databases of group {id} now"));
        }
        served = serves;
        if serves && !made {
            match gateway.databases().ensure_here(&name).await {
                Ok(()) => made = true,
                Err(e) => said.say(&format!("database {name} is not there yet: {}", e.message)),
            }
        }
        tokio::time::sleep(LOOK).await;
    }
}

/// The runtime a node's sessions run on: parsing and planning recurse, so its threads have the
/// stack that takes.
pub fn runtime(threads: Option<usize>) -> io::Result<Runtime> {
    runtime_of(threads, 0)
}

/// The same for so many `sessions`: each may have a thread wait for it in the middle of a query, as
/// for a sequence that another changes, and what it waits for needs threads too.
pub fn runtime_of(threads: Option<usize>, sessions: usize) -> io::Result<Runtime> {
    /// Tokio's own number, for whatever else waits.
    const OTHERS: usize = 512;
    let mut b = Builder::new_multi_thread();
    b.max_blocking_threads(sessions.saturating_add(OTHERS));
    if let Some(n) = threads {
        b.worker_threads(n);
    }
    b.thread_stack_size(pscale_sql::STACK_BYTES)
        .thread_name("pscale")
        .enable_all()
        .build()
}

/// A node that serves. Dropping it stops its clock and its links to others, not its sessions: those
/// end with the runtime, and one on a thread of its own at its client's next pause.
pub struct Node {
    address: SocketAddr,
    threads: Vec<JoinHandle<()>>,
    state: Arc<State>,
    /// The threads that help long queries, and who else has a core.
    pool: Arc<Pool>,
    /// The threads that busy sessions have of their own.
    seats: Arc<Seats>,
    /// The groups it has a voter of.
    groups: BTreeMap<GroupId, Store>,
    gateway: Option<Arc<Gateway>>,
    asked: Arc<AtomicU64>,
    /// The fragments that ran here for other nodes.
    ran: Arc<Ran>,
    _network: Option<Arc<Network>>,
    _tasks: JoinSet<()>,
}

impl Node {
    /// Opens the data, listens and serves, on the runtime this is called on.
    pub async fn start(mut config: Config) -> Result<Node, Error> {
        let cores = match config.threads {
            Some(n) => n,
            None => thread::available_parallelism()?.get(),
        };
        let pool = Arc::new(Pool::new(cores, |wait| blocking(wait)));
        let most = cores.saturating_sub(1);
        config.sql.helpers = Some(Helpers::new(Arc::clone(&pool) as _, most));
        // Refused before anything is written.
        let listener = TcpListener::bind(&config.listen).await?;
        let mut node = Node {
            address: listener.local_addr()?,
            threads: Vec::new(),
            state: Arc::default(),
            pool: Arc::clone(&pool),
            seats: seats(config.own_threads, &pool),
            groups: BTreeMap::new(),
            gateway: None,
            asked: Arc::default(),
            ran: Arc::default(),
            _network: None,
            _tasks: JoinSet::new(),
        };
        match config.cluster.clone() {
            None => node.alone(config, listener).await?,
            Some(c) => node.among(config, listener, c).await?,
        }
        for _ in 0..most {
            let helper = help(
                Arc::clone(&pool),
                Handle::current(),
                Arc::clone(&node.state),
            )?;
            node.threads.push(helper);
        }
        Ok(node)
    }

    /// Serves as the only node.
    async fn alone(&mut self, config: Config, listener: TcpListener) -> Result<(), Error> {
        let mut o = Opened::open(&config, &[DIRECTORY]).await?;
        let (files, searches) = (o.files.remove(&DIRECTORY), o.searches);
        let secrets = Secrets::of(&config, &o.key);
        let with_files = files.is_some();
        let keys = Keys::new(o.key);
        let store = match files {
            Some(files) => Store::open_with_files(o.disk, keys, SystemClock, o.settings, files),
            None => Store::open(o.disk, keys, SystemClock, o.settings),
        };
        let store = store.map_err(Error::Log)?;
        self.groups = BTreeMap::from([(DIRECTORY, store.clone())]);
        let databases = Databases::alone(store.clone());
        let gateway = secrets.gateway(self.groups.clone(), databases, searches, config.sql);
        let gateway = Arc::new(gateway);
        // Before the first commit: the log's clock moves only with the ticks.
        self.run(store.clone(), &gateway)?;
        if with_files {
            self.keep_files(store)?;
        }
        let made = gateway.databases().ensure_here(&config.database).await;
        made.map_err(Error::Catalog)?;
        let server = Server::shared(gateway).with_watch(watch(&self.pool));
        let server = server.with_own_threads(Arc::clone(&self.seats));
        tokio::spawn(server.run(listener));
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
        if ids.is_empty() {
            return Err(bad(format!("node {} is in no group", c.node)).into());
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
        let searches = o.searches;
        let groups = mine.into_iter().map(|(id, voters)| GroupSettings {
            id,
            voters,
            files: o.files.remove(&id),
        });
        let (links, own) = {
            let nodes = c.file.nodes.keys().copied();
            Links::new(c.node, nodes.filter(|n| *n != c.node).collect())
        };
        self.asked = links.asked();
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
        let here = ids.iter().filter_map(|id| Some((*id, store.group(*id)?)));
        self.groups = here.collect();
        let guide = Guide::new(links.clone(), &c.file.groups, &self.groups);
        let databases = Databases::among(
            self.groups.get(&DIRECTORY).cloned(),
            c.file.groups.keys().copied().collect(),
            Directory(Arc::clone(&guide)),
        );
        let gateway = secrets.gateway(self.groups.clone(), databases, searches, config.sql);
        let gateway = Arc::new(gateway);
        self.ran = gateway.ran();
        let fragments = gateway.fragments();
        for store in self.groups.values().filter(|_| config.fragments) {
            store.run_fragments(Arc::clone(&fragments));
        }
        let ways = Ways {
            guide: Arc::clone(&guide),
            gateway: Arc::clone(&gateway),
        };
        let nodes: Vec<_> = c.file.nodes.keys().copied().collect();
        let serve = pscale_relay::Settings::default();
        let relay = Relay::new(c.node, nodes, Arc::clone(&gateway), ways, serve);
        let others = guide.others();
        let clients = Arc::new(Clients {
            relay: Arc::new(relay),
            gateway: Arc::clone(&gateway),
            guide: Arc::clone(&guide),
            watch: watch(&self.pool),
        });
        let mut lanes = Vec::new();
        for _ in 0..lanes_of(self.pool.cores(), c.file.nodes.len() - 1) {
            let (lane, thread) = pass_on(Arc::clone(&self.state))?;
            lanes.push(lane);
            self.threads.push(thread);
        }
        let (network, tasks) = links::connect(
            (&links, own),
            lanes,
            store.clone(),
            Arc::clone(&clients),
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
            let all: Vec<Store> = self.groups.values().cloned().collect();
            all.into_iter().try_for_each(|s| self.keep_files(s))?;
        }
        for (id, store) in &self.groups {
            let (gateway, name) = (Arc::clone(&gateway), config.database.clone());
            self._tasks
                .spawn(when_leading(gateway, *id, store.clone(), name));
        }
        for id in others {
            self._tasks.spawn(Arc::clone(&guide).keep_up(id));
        }
        let (seats, watch) = (Arc::clone(&self.seats), Arc::clone(&clients.watch));
        let serve = move |line| {
            let relay = Arc::clone(&clients.relay);
            async move { relay.serve(line).await }
        };
        tokio::spawn(pscale_wire::listen(listener, seats, watch, serve));
        Ok(())
    }

    /// Starts the clock.
    fn run(&mut self, store: Store, gateway: &Arc<Gateway>) -> io::Result<()> {
        let state = Arc::clone(&self.state);
        self._tasks.spawn(close_idle(Arc::clone(gateway), state));
        self.gateway = Some(Arc::clone(gateway));
        let pool = Arc::clone(&self.pool);
        let ticker = tick(store, gateway.deadlines(), pool, Arc::clone(&self.state))?;
        self.threads.push(ticker);
        Ok(())
    }

    /// Starts the work on `store`'s files.
    fn keep_files(&mut self, store: Store) -> io::Result<()> {
        let watch = watch(&self.pool);
        let keeper = maintain(store, Handle::current(), Arc::clone(&self.state), watch)?;
        self.threads.push(keeper);
        Ok(())
    }

    /// The groups whose databases' sessions run here now. Each group has one node that serves it, or
    /// none for a moment.
    pub fn serves(&self) -> Vec<GroupId> {
        let now = self.groups.iter().filter(|(_, s)| s.serves());
        now.map(|(id, _)| *id).collect()
    }

    /// The term in which each of [`Node::serves`]'s groups is served.
    pub fn terms(&self) -> Vec<(GroupId, u64)> {
        let of = |(id, s): (&GroupId, &Store)| Some((*id, s.in_this_term()?.0));
        self.groups.iter().filter_map(of).collect()
    }

    /// Threads that run sessions now, whichever node their clients reached.
    pub fn at_work(&self) -> usize {
        self.pool.sessions()
    }

    /// Its clients whose sessions have a thread of their own now.
    pub fn own_threads(&self) -> usize {
        self.seats.taken()
    }

    /// How many databases are open here.
    pub fn open_databases(&self) -> usize {
        self.gateway.as_ref().map_or(0, |g| g.open_databases())
    }

    /// How many messages went from transactions here to their parts on other nodes, so far.
    pub fn asked(&self) -> u64 {
        self.asked.load(Ordering::Relaxed)
    }

    /// The fragments of plans that it ran for other nodes, so far.
    pub fn ran(&self) -> &Ran {
        &self.ran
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
        self.pool.close();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_that_pass_clients_on_follow_the_cores_and_the_peers() {
        for (cores, peers, n) in [
            (1, 0, 1),
            (4, 2, 1),
            (16, 2, 4),
            (256, 2, 32),
            (128, 30, 17),
        ] {
            assert_eq!(lanes_of(cores, peers), n, "{cores} cores, {peers} peers");
        }
        assert_eq!(lanes_of(128, 1_023), 1);
    }
}
