//! The side that holds the client.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pscale_crypto::SecureRandom;
use pscale_crypto::module::ModuleRandom;
use pscale_rpc::{Channel, Lane, NodeId};
use pscale_wire::{
    Block, CancelFlag, Config, Connection, DEFAULT_MAX_MESSAGE, Flow, Out, PgError, Service,
    Transport, TxStatus, code, fill,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tokio::time::{Instant, sleep};

use crate::client::{Client, Held, Kept};
use crate::link::{End, Link, malformed, split};
use crate::said::{Hello, Kind};
use crate::track::Track;
use crate::{Finally, Line, Nodes, Place, Relay, lock};

/// Between two looks for a node that serves the database.
const LOOK: Duration = Duration::from_millis(20);
/// The longest message from a session's node: a row, which goes in one with what precedes it.
pub(crate) const MAX: usize = 1 << 30;

/// Whether `e` says that this node does not serve the database.
pub(crate) fn is_elsewhere(e: &PgError) -> bool {
    e.code == code::CANNOT_CONNECT_NOW
}

fn nobody() -> PgError {
    PgError::fatal(
        code::CANNOT_CONNECT_NOW,
        "the database system is not accepting queries",
    )
    .with_detail("No node serves the database now.")
}

fn not_here() -> PgError {
    PgError::fatal(
        code::CANNOT_CONNECT_NOW,
        "this node does not serve the database",
    )
    .with_detail("The client asked not to be passed on, by \"pscale.direct\".")
}

fn full() -> PgError {
    PgError::fatal(code::OUT_OF_MEMORY, "out of memory")
        .with_detail("The node's room for large messages is used up.")
}

fn lost() -> PgError {
    PgError::error(
        code::TRANSACTION_RESOLUTION_UNKNOWN,
        "the node that ran the statement was lost",
    )
    .with_detail("What it was doing may have been done or not.")
}

/// What became of a session at one node.
enum Next {
    /// The client or its session is done.
    Over,
    /// It goes on wherever its data is served now.
    Elsewhere,
}

/// The way to the client from a session on this node.
struct Here<'a, L>(&'a mut L, &'a mut Kept);

impl<L: Line> Transport for Here<'_, L> {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        self.1.note(out.state(), out.ready_status().is_some())?;
        self.0.say(out.bytes()).await
    }
}

/// Reads and forgets the rest of a message that is answered already.
async fn discard(
    left: &mut usize,
    input: &mut Vec<u8>,
    from: &mut (impl AsyncRead + Unpin),
) -> io::Result<bool> {
    while *left > 0 {
        if input.is_empty() && fill(input, from).await? == 0 {
            return Ok(false);
        }
        let n = (*left).min(input.len());
        input.drain(..n);
        *left -= n;
    }
    Ok(true)
}

impl<S: Service, N: Nodes> Relay<S, N> {
    /// Serves one client to its end: who it is, then its session, wherever that runs.
    pub async fn serve<L: Line>(self: &Arc<Self>, mut line: L) -> io::Result<()> {
        let mut rng = ModuleRandom::new();
        let mut key = [0; 4];
        rng.fill(&mut key)
            .map_err(|_| io::Error::other("no randomness for the cancel key"))?;
        let key = u32::from_be_bytes(key);
        let flag = CancelFlag::new();
        let pid = self.admit(key, &flag)?;
        let _listed = Finally(|| drop(lock(&self.clients).remove(&pid)));
        let mut conn = self.connection(pid, key, &flag);
        let mut greeter = Vec::new();
        let flow = loop {
            if fill(conn.input(), &mut line).await? == 0 {
                return Ok(());
            }
            greeter.clear();
            let flow = conn.process(&*self.svc, &mut rng, &mut greeter).await?;
            // Before it hears that it is let in: libpq tries its next host only until then.
            if flow == Flow::Authenticated
                && self.nodes.wants_direct(conn.startup())
                && !self.serves(&conn.startup().database).await
            {
                refuse(&mut line, &not_here()).await?;
                return Ok(());
            }
            line.say(&greeter).await?;
            if flow != Flow::Continue {
                break flow;
            }
        };
        match flow {
            Flow::Authenticated => {}
            Flow::Cancel { pid, key } => {
                self.cancel(pid, key).await;
                return Ok(());
            }
            _ => return Ok(()),
        }
        let client = Client {
            pid,
            key,
            startup: conn.startup().clone(),
            input: std::mem::take(conn.input()),
            held: None,
            discard: 0,
            began: false,
            kept: Kept::default(),
            status: TxStatus::Idle,
            block: Block::None,
            skip: false,
        };
        drop(conn);
        self.follow(client, line, rng).await
    }

    /// Whether this node serves `database`, as far as can be told now.
    async fn serves(&self, database: &str) -> bool {
        match self.nodes.find(database).await {
            Some(home) => self.nodes.serving(&home).await == Some(self.me),
            None => false,
        }
    }

    fn connection(&self, pid: u32, key: u32, flag: &CancelFlag) -> Connection<S> {
        let config = Config {
            max_message_bytes: DEFAULT_MAX_MESSAGE,
            pid,
            key,
        };
        Connection::new(config, flag.clone())
            .with_budget(Arc::clone(&self.budget))
            .movable()
    }

    /// Runs the client's session wherever its data is served, from node to node.
    async fn follow<L: Line>(
        self: &Arc<Self>,
        mut c: Client,
        mut line: L,
        mut rng: ModuleRandom,
    ) -> io::Result<()> {
        let mut since = Instant::now();
        let mut home = None;
        loop {
            // What a session gave back is large only if it began with a large message.
            if c.held.is_none() {
                c.held = Held::take(&self.budget, c.input.len());
            }
            if c.held.is_none() {
                refuse(&mut line, &full()).await?;
                return Ok(());
            }
            if since.elapsed() >= self.settings.wait {
                refuse(&mut line, &nobody()).await?;
                return Ok(());
            }
            // One that is not there yet may be at the next look.
            if home.is_none() || !c.began {
                home = self.nodes.find(&c.startup.database).await;
            }
            let at = match &home {
                Some(home) => self.nodes.serving(home).await.map(|n| (n, home)),
                None => None,
            };
            let Some((at, home)) = at else {
                sleep(LOOK).await;
                continue;
            };
            let began = Instant::now();
            let next = if at == self.me {
                self.here(&mut c, &mut line, &mut rng).await?
            } else {
                let next;
                (next, c, line) = self.apart((at, home), c, line).await?;
                next
            };
            match next {
                (Next::Over, _) => return Ok(()),
                (Next::Elsewhere, ran) => {
                    if ran {
                        since = Instant::now();
                    }
                    // Not at once: who served it last may not know yet that it does no more.
                    if began.elapsed() < LOOK {
                        sleep(LOOK).await;
                    }
                }
            }
        }
    }

    /// Runs the session on this node; also whether it ran at all.
    async fn here<L: Line>(
        &self,
        c: &mut Client,
        line: &mut L,
        rng: &mut ModuleRandom,
    ) -> io::Result<(Next, bool)> {
        // A new one: who waits for the old one's is the session that has ended.
        let flag = CancelFlag::new();
        let conn = self.connection(c.pid, c.key, &flag);
        let mut conn = conn.authenticated(c.startup.clone());
        if let Err(e) = conn.begin(&*self.svc, c.resume()).await {
            if is_elsewhere(&e) {
                return Ok((Next::Elsewhere, false));
            }
            return refuse(line, &e).await;
        }
        self.place(c.pid, Place::Here(flag));
        conn.greet(&mut Here(line, &mut c.kept)).await?;
        if !discard(&mut c.discard, &mut c.input, line).await? {
            return Ok((Next::Over, true));
        }
        // What came with the last bytes is handled before more is read.
        *conn.input() = std::mem::take(&mut c.input);
        c.held = None;
        let flow = loop {
            let mut to = Here(line, &mut c.kept);
            match conn.process(&*self.svc, rng, &mut to).await? {
                Flow::Continue => {}
                flow => break flow,
            }
            if fill(conn.input(), line).await? == 0 {
                break Flow::Close;
            }
        };
        if flow != Flow::Moved {
            return Ok((Next::Over, true));
        }
        c.input = std::mem::take(conn.input());
        c.settled();
        c.status = conn.tx_status();
        c.stopped();
        Ok((Next::Elsewhere, true))
    }

    /// [`Relay::there`], on the runtime for that if there is one.
    async fn apart<L: Line>(
        self: &Arc<Self>,
        (at, home): (NodeId, &N::Home),
        mut c: Client,
        line: L,
    ) -> io::Result<((Next, bool), Client, L)> {
        let (mut from, mut to, rest) = line.part()?;
        let Some((on, lane)) = self.nodes.lane(c.pid) else {
            let ends = (&mut from, &mut to);
            let next = self.there((at, home), None, &mut c, ends).await?;
            return Ok((next, c, L::join(from, to, rest)?));
        };
        let (this, home) = (Arc::clone(self), home.clone());
        let run = on.spawn(async move {
            let (mut from, mut to) = L::renew(from, to)?;
            let ends = (&mut from, &mut to);
            let next = this.there((at, &home), Some(lane), &mut c, ends);
            io::Result::Ok((next.await?, c, from, to))
        });
        // It ends with this one.
        let abort = run.abort_handle();
        let _ends = Finally(|| abort.abort());
        let (next, c, from, to) = run.await.map_err(io::Error::other)??;
        let (from, to) = L::renew(from, to)?;
        Ok((next, c, L::join(from, to, rest)?))
    }

    /// Has node `at` run the session, and passes on what both sides say.
    async fn there<R, W>(
        &self,
        (at, home): (NodeId, &N::Home),
        lane: Option<Lane>,
        c: &mut Client,
        (from, to): (&mut R, &mut W),
    ) -> io::Result<(Next, bool)>
    where
        R: AsyncRead + Send + Unpin,
        W: AsyncWrite + Send + Unpin,
    {
        let elsewhere = Ok((Next::Elsewhere, false));
        // The lane's connection may be the last to come up.
        let own = lane.and_then(|lane| self.nodes.open_in(lane, at));
        let channel = own.or_else(|| self.nodes.open(at));
        let Some(channel) = channel else {
            return elsewhere;
        };
        self.place(c.pid, Place::At(at));
        let hello = Hello::Session {
            pid: c.pid,
            key: c.key,
            startup: c.startup.clone(),
            resume: c.resume(),
        };
        if channel.send(&hello.encode()).await.is_err() {
            return elsewhere;
        }
        drop(hello);
        let Ok(Some(first)) = channel.recv(MAX).await else {
            return elsewhere;
        };
        let (output, state, t) = split(&first)?;
        match t.kind {
            Kind::Refused => return elsewhere,
            Kind::Moved => return Err(malformed()),
            Kind::End => {
                to.write_all(output).await?;
                return Ok((Next::Over, true));
            }
            Kind::Output => {}
        }
        c.kept.note(state, t.ready.is_some())?;
        to.write_all(output).await?;
        c.status = t.ready.unwrap_or(c.status);
        c.began = true;
        if !discard(&mut c.discard, &mut c.input, from).await? {
            return Ok((Next::Over, true));
        }
        self.pass((at, home), &channel, c, (from, to)).await
    }

    /// Passes on what the client and node at the other end of `channel` say, until one is done or lost.
    async fn pass<R, W>(
        &self,
        (at, home): (NodeId, &N::Home),
        channel: &Channel,
        c: &mut Client,
        (from, to): (&mut R, &mut W),
    ) -> io::Result<(Next, bool)>
    where
        R: AsyncRead + Send + Unpin,
        W: AsyncWrite + Send + Unpin,
    {
        let link = Link {
            channel,
            track: Mutex::new(Track::resumed(c.skip)),
            stop: Notify::new(),
            ended: AtomicBool::new(false),
            idle: AtomicBool::new(c.status == TxStatus::Idle),
        };
        let there = || self.nodes.is_still(home, at);
        c.settled();
        let (mut input, mut held) = (std::mem::take(&mut c.input), c.held.take());
        let end = tokio::select! {
            biased;
            end = link.down(c, to) => end?,
            end = link.up((&mut input, &mut held), from, there) => end?,
        };
        match end {
            End::Over => return Ok((Next::Over, true)),
            End::Left => {
                c.stopped();
                c.input = input;
            }
            End::Moved(mut rest) => {
                rest.append(&mut input);
                c.input = rest;
                c.stopped();
            }
            End::Lost => {
                let mut out = Out::default();
                let told = match c.status {
                    TxStatus::Idle => TxStatus::Idle,
                    _ => TxStatus::Failed,
                };
                let l = lock(&link.track).lose(&mut out, &lost(), told);
                if l.under_way {
                    c.status = told;
                }
                c.block = match c.status {
                    TxStatus::Idle => Block::None,
                    TxStatus::InBlock => Block::Lost,
                    TxStatus::Failed => Block::Failed,
                };
                c.kept.forget();
                (c.skip, c.discard, c.input) = (l.skip, l.discard, l.head);
                c.input.append(&mut input);
                to.write_all(out.bytes()).await?;
                if link.ended.load(Relaxed) && c.input.is_empty() {
                    // It has all its answers and asks for nothing more.
                    return Ok((Next::Over, true));
                }
            }
        }
        Ok((Next::Elsewhere, true))
    }
}

/// Tells the client why it has no session.
async fn refuse(to: &mut impl Line, e: &PgError) -> io::Result<(Next, bool)> {
    let mut out = Out::default();
    out.error(e);
    to.say(out.bytes()).await?;
    Ok((Next::Over, true))
}
