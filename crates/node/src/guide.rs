//! Finds the node that serves a group or a database.
//!
//! A node knows the leaders of the groups it has a voter of. Of the others it asks their voters, and
//! believes only one that says so of itself.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use bytes::Bytes;
use pscale_catalog::Home;
use pscale_gateway::{Asked, DIRECTORY, Databases, Elsewhere, Gateway, Wanted};
use pscale_relay::Nodes;
use pscale_rpc::{Channel, Lane};
use pscale_store::Store;
use pscale_txlog::GroupId;
use pscale_wire::startup::Startup;
use pscale_wire::{PgError, code};
use tokio::runtime::Handle;
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, timeout};

use crate::asked::{Answer, MAX, Question};
use crate::links::Links;

/// An answer is as good as new for this long: many clients ask at once when a leader is lost.
const FRESH: Duration = Duration::from_millis(20);
/// Between two looks who serves a group that clients of this node have sessions in.
const LOOK: Duration = Duration::from_secs(1);
/// How long a node has to say what it knows: one that says nothing may be lost.
const SAY: Duration = Duration::from_secs(1);
/// And to create a database, which waits for a disk of another node.
const CREATE: Duration = Duration::from_secs(10);

/// One group, as this node finds it.
struct Way {
    voters: Vec<u64>,
    /// If this node has one of them.
    here: Option<Store>,
    /// Who said last that it serves the group, 0 for nobody.
    serving: AtomicU64,
    /// When the voters were asked last. Held while they are.
    asked: Mutex<Option<Instant>>,
}

/// Finds who serves what.
pub(crate) struct Guide {
    links: Arc<Links>,
    groups: BTreeMap<GroupId, Way>,
}

/// Why there is no answer.
enum Silent {
    /// The question was not asked.
    Unasked,
    /// It was, and perhaps heard.
    Lost,
}

fn nobody() -> PgError {
    PgError::fatal(
        code::CANNOT_CONNECT_NOW,
        "the database system is not accepting queries",
    )
}

impl Guide {
    /// Finds the `groups`, each with its voters, for the node that has the stores `here`.
    pub(crate) fn new(
        links: Arc<Links>,
        groups: &BTreeMap<GroupId, Vec<u64>>,
        here: &BTreeMap<GroupId, Store>,
    ) -> Arc<Self> {
        let way = |(g, voters): (&GroupId, &Vec<u64>)| {
            let way = Way {
                voters: voters.clone(),
                here: here.get(g).cloned(),
                serving: AtomicU64::new(0),
                asked: Mutex::default(),
            };
            (*g, way)
        };
        Arc::new(Guide {
            links,
            groups: groups.iter().map(way).collect(),
        })
    }

    /// Who serves `group`, as far as is known here.
    pub(crate) fn known(&self, group: GroupId) -> Option<u64> {
        let way = self.groups.get(&group)?;
        match &way.here {
            None => Some(way.serving.load(Relaxed)).filter(|n| *n != 0),
            Some(store) if store.serves() => Some(self.links.node()),
            Some(store) => self.leader(store),
        }
    }

    /// The nodes that have a voter of `group`.
    pub(crate) fn voters(&self, group: GroupId) -> &[u64] {
        self.groups.get(&group).map_or(&[], |w| &w.voters)
    }

    /// Who else leads `store`'s group. This node may lead it without serving it: it waits for its term's
    /// first entry, or for its lease.
    fn leader(&self, store: &Store) -> Option<u64> {
        store.leader().filter(|n| *n != self.links.node())
    }

    /// Who serves `group`, asked for if this node has no voter of it.
    pub(crate) async fn serving(&self, group: GroupId) -> Option<u64> {
        let way = self.groups.get(&group)?;
        if way.here.is_none() {
            let mut asked = way.asked.lock().await;
            if asked.is_none_or(|t| t.elapsed() >= FRESH) {
                let found = self.ask_voters(group, way).await;
                way.serving.store(found.unwrap_or(0), Relaxed);
                *asked = Some(Instant::now());
            }
        }
        self.known(group)
    }

    async fn ask_voters(&self, group: GroupId, way: &Way) -> Option<u64> {
        let last = self.known(group);
        // One that is only slow is not to lose its sessions here.
        let mut slow = None;
        let mut next: VecDeque<u64> = last.into_iter().collect();
        next.extend(&way.voters);
        let mut done = Vec::new();
        while let Some(n) = next.pop_front() {
            if done.contains(&n) {
                continue;
            }
            done.push(n);
            match self.ask(n, &Question::Serves(group), SAY).await {
                Ok(Answer::Yes) => return Some(n),
                Ok(Answer::NotHere(Some(other))) if way.voters.contains(&other) => {
                    next.push_front(other);
                }
                Err(Silent::Lost) if last == Some(n) => slow = last,
                _ => {}
            }
        }
        slow
    }

    async fn ask(&self, node: u64, q: &Question, wait: Duration) -> Result<Answer, Silent> {
        let channel = self.links.open(node).ok_or(Silent::Unasked)?;
        let asked = async {
            channel.send(&q.encode()).await.ok()?;
            Answer::decode(&channel.recv(MAX).await.ok()??)
        };
        let said = timeout(wait, asked).await;
        said.ok().flatten().ok_or(Silent::Lost)
    }

    /// Keeps up with who serves the groups that were ever asked for: a client that says nothing is
    /// to leave a node that was lost before it sends to it.
    pub(crate) async fn keep_up(self: Arc<Self>, group: GroupId) {
        loop {
            sleep(LOOK).await;
            let way = self.groups.get(&group);
            if let Some(Way {
                here: None, asked, ..
            }) = way
                && asked.lock().await.is_some()
            {
                self.serving(group).await;
            }
        }
    }

    /// The groups this node has no voter of.
    pub(crate) fn others(&self) -> Vec<GroupId> {
        let others = self.groups.iter().filter(|(_, w)| w.here.is_none());
        others.map(|(g, _)| *g).collect()
    }

    /// Answers `question`, the first message of `channel`.
    pub(crate) async fn answer(&self, databases: &Databases, channel: Channel, question: Bytes) {
        let Some(q) = Question::decode(&question) else {
            return;
        };
        let here = self.groups.get(&q.group()).and_then(|w| w.here.as_ref());
        let not_here = || Answer::NotHere(here.and_then(|s| self.leader(s)));
        let said = match &q {
            Question::Serves(_) if here.is_some_and(Store::serves) => Ok(Answer::Yes),
            Question::Serves(_) => Ok(not_here()),
            Question::Find(name) => databases.find_here(name).await.map(Answer::Found),
            Question::Create(name, wanted) => {
                let made = databases.create_here(name, *wanted).await;
                made.map(|()| Answer::Yes)
            }
        };
        let said = said.unwrap_or_else(|e| match e.code {
            code::CANNOT_CONNECT_NOW => not_here(),
            _ => Answer::failed(&e),
        });
        if channel.send(&said.encode()).await.is_ok() {
            channel.finish();
            channel.gone().await;
        }
    }

    /// Asks whoever serves the directory, as far as is known.
    async fn directory(&self, q: Question, wait: Duration) -> Result<Answer, PgError> {
        let to = self.known(DIRECTORY);
        let to = to.filter(|n| *n != self.links.node()).ok_or_else(nobody)?;
        match self.ask(to, &q, wait).await {
            Ok(Answer::Failed(code, message)) => Err(PgError::error(code, message)),
            Ok(Answer::NotHere(_)) | Err(Silent::Unasked) => Err(nobody()),
            Ok(answer) => Ok(answer),
            Err(Silent::Lost) if matches!(q, Question::Create(..)) => {
                let e = "the node that keeps the directory of databases was lost";
                Err(PgError::error(code::TRANSACTION_RESOLUTION_UNKNOWN, e)
                    .with_detail("The database may have been created or not."))
            }
            Err(Silent::Lost) => Err(nobody()),
        }
    }
}

/// Another node's way to the directory.
pub(crate) struct Directory(pub(crate) Arc<Guide>);

impl Elsewhere for Directory {
    fn find<'a>(&'a self, name: &'a str) -> Asked<'a, Option<Home>> {
        Box::pin(async move {
            self.seek().await?;
            match self.0.directory(Question::Find(name.into()), SAY).await? {
                Answer::Found(home) => Ok(home),
                _ => Err(nobody()),
            }
        })
    }

    fn seek(&self) -> Asked<'_, ()> {
        Box::pin(async move {
            self.0
                .serving(DIRECTORY)
                .await
                .map(|_| ())
                .ok_or_else(nobody)
        })
    }

    fn create<'a>(&'a self, name: &'a str, wanted: Wanted) -> Asked<'a, ()> {
        let q = Question::Create(name.into(), wanted);
        Box::pin(async move { self.0.directory(q, CREATE).await.map(|_| ()) })
    }
}

/// How a relay finds the node that runs a database's sessions.
pub(crate) struct Ways {
    pub(crate) guide: Arc<Guide>,
    pub(crate) gateway: Arc<Gateway>,
}

impl Nodes for Ways {
    /// A database's group; none if there is no such database, which this node can say as well as another.
    type Home = Option<GroupId>;

    async fn find(&self, database: &str) -> Option<Self::Home> {
        match self.gateway.databases().find(database).await {
            Ok(home) => Some(home.map(|h| h.group)),
            Err(e) if e.code == code::CANNOT_CONNECT_NOW => None,
            // It will fail for the session too, and tell the client why.
            Err(_) => Some(None),
        }
    }

    async fn serving(&self, home: &Self::Home) -> Option<u64> {
        match home {
            Some(group) => self.guide.serving(*group).await,
            None => Some(self.guide.links.node()),
        }
    }

    fn wants_direct(&self, startup: &Startup) -> bool {
        pscale_gateway::wants_direct(startup)
    }

    fn is_still(&self, home: &Self::Home, node: u64) -> bool {
        home.is_some_and(|g| self.guide.known(g) == Some(node))
    }

    fn open(&self, node: u64) -> Option<Channel> {
        self.guide.links.open(node)
    }

    fn lane(&self, pid: u32) -> Option<(Handle, Lane)> {
        self.guide.links.lane(pid)
    }

    fn open_in(&self, lane: Lane, node: u64) -> Option<Channel> {
        self.guide.links.open_in(lane, node)
    }
}
