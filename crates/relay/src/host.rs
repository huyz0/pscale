//! The side that runs a session for a client of another node.

use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use pscale_crypto::module::ModuleRandom;
use pscale_rpc::Channel;
use pscale_wire::startup::Startup;
use pscale_wire::{
    CancelFlag, Config, Connection, DEFAULT_MAX_MESSAGE, Flow, Out, Resume, Service, Transport,
};

use crate::said::{Hello, Kind, Trailer};
use crate::{Finally, Known, Nodes, Place, Relay, lock};

/// The longest message taken from the client's node: a session's settings and statements, which its
/// own memory bounds, or 64 KiB of what the client sent.
const MAX: usize = 256 << 20;
/// Between two attempts to end the statement of a client that has gone: one between two statements
/// has nothing to end.
const AGAIN: Duration = Duration::from_millis(100);

/// Sends a session's output to the node that holds its client.
struct Back<'a>(&'a Channel);

impl Transport for Back<'_> {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        let t = Trailer {
            ready: out.ready_status(),
            skipping: out.skipping(),
            settled: out.settled(),
            state: u32::try_from(out.state().len()).map_err(io::Error::other)?,
            ..Trailer::of(Kind::Output)
        };
        out.append_state();
        out.append(&t.encode());
        self.0.send(out.bytes()).await.map_err(io::Error::other)
    }
}

impl<S: Service, N: Nodes> Relay<S, N> {
    /// Serves a channel that another node opened, until it lets go.
    pub async fn host(&self, channel: Channel) {
        let first = channel.recv(MAX).await;
        let Ok(Some(first)) = first else { return };
        match Hello::decode(&first) {
            Some(Hello::Session {
                pid,
                key,
                startup,
                resume,
            }) => {
                drop(first);
                self.run(&channel, (pid, key), startup, resume).await;
            }
            Some(Hello::Cancel { pid, key, find }) => {
                self.cancel_here(pid, key, find).await;
                channel.finish();
            }
            None => {}
        }
    }

    async fn cancel_here(&self, pid: u32, key: u32, find: bool) {
        let known = |k: &&Known| k.key == key;
        let hosted = lock(&self.hosted)
            .get(&pid)
            .filter(known)
            .map(|k| k.place.clone());
        let client = || {
            lock(&self.clients)
                .get(&pid)
                .filter(known)
                .map(|k| k.place.clone())
        };
        match hosted.or_else(client) {
            Some(Place::Here(flag)) => flag.cancel(),
            Some(Place::At(to)) if find => {
                let find = false;
                self.ask(to, Hello::Cancel { pid, key, find }).await;
            }
            _ => {}
        }
    }

    async fn run(
        &self,
        channel: &Channel,
        (pid, key): (u32, u32),
        startup: Startup,
        resume: Option<Resume>,
    ) {
        let flag = CancelFlag::new();
        let config = Config {
            max_message_bytes: DEFAULT_MAX_MESSAGE,
            pid,
            key,
        };
        let mut conn = Connection::<S>::new(config, flag.clone())
            .with_budget(Arc::clone(&self.budget))
            .movable()
            .authenticated(startup);
        if let Err(e) = conn.begin(&*self.svc, resume).await {
            let mut last = Vec::new();
            let kind = if crate::front::is_elsewhere(&e) {
                Kind::Refused
            } else {
                let mut out = Out::default();
                out.error(&e);
                last.extend_from_slice(out.bytes());
                Kind::End
            };
            last.extend_from_slice(&Trailer::of(kind).encode());
            return self.end(channel, &last).await;
        }
        let place = Place::Here(flag.clone());
        let old = lock(&self.hosted).insert(pid, Known { key, place });
        // The client's node has given that one up.
        if let Some(Known {
            place: Place::Here(f),
            ..
        }) = old
        {
            f.cancel();
        }
        let _listed = Finally(|| {
            let mut all = lock(&self.hosted);
            let own = |k: &Known| matches!(&k.place, Place::Here(f) if f.is_same(&flag));
            if all.get(&pid).is_some_and(own) {
                all.remove(&pid);
            }
        });
        // The first message says that the session runs, whether or not it has something to tell.
        let mut back = Back(channel);
        if conn.greet(&mut back).await.is_err() {
            return;
        }
        let mut rng = ModuleRandom::new();
        loop {
            let bytes = match channel.recv(MAX).await {
                Ok(Some(b)) => b,
                // The client sends no more. It may still read what it was sent.
                Ok(None) => return self.end(channel, &Trailer::of(Kind::End).encode()).await,
                Err(_) => return,
            };
            conn.feed(&bytes);
            drop(bytes);
            let flow = {
                let mut run = pin!(conn.process(&*self.svc, &mut rng, &mut back));
                tokio::select! {
                    biased;
                    flow = &mut run => flow,
                    // Nobody waits for the answer. What runs is ended as a client would end it: its
                    // transaction must not be left half way through a step.
                    () = channel.gone() => loop {
                        flag.cancel();
                        tokio::select! {
                            _ = &mut run => return,
                            () = tokio::time::sleep(AGAIN) => {}
                        }
                    },
                }
            };
            match flow {
                Ok(Flow::Continue) => {}
                Ok(Flow::Moved) => {
                    let mut rest = std::mem::take(conn.input());
                    drop(conn);
                    rest.extend_from_slice(&Trailer::of(Kind::Moved).encode());
                    return self.hand_back(channel, &rest).await;
                }
                Ok(_) => {
                    return self.end(channel, &Trailer::of(Kind::End).encode()).await;
                }
                Err(_) => return,
            }
        }
    }

    /// Sends back what the client sent since: `rest` first, then what is still on its way.
    async fn hand_back(&self, channel: &Channel, rest: &[u8]) {
        if channel.send(rest).await.is_err() {
            return;
        }
        while let Ok(Some(more)) = channel.recv(MAX).await {
            if channel.send(&more).await.is_err() {
                return;
            }
        }
        channel.finish();
        channel.gone().await;
    }

    /// Says a last word, which must arrive before the channel is let go.
    async fn end(&self, channel: &Channel, last: &[u8]) {
        if channel.send(last).await.is_ok() {
            channel.finish();
            channel.gone().await;
        }
    }
}
