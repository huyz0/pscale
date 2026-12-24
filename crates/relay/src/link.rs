//! Both directions between a client and its session at another node.

use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pscale_rpc::Channel;
use pscale_wire::{IDLE_BUFFER, TxStatus, fill};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;

use crate::client::{Client, Held};
use crate::front::MAX;
use crate::lock;
use crate::said::{Kind, Trailer};
use crate::track::Track;

/// How a session at another node ended.
pub(crate) enum End {
    /// By itself, or its client did.
    Over,
    /// Its node serves the data no longer, and nothing is under way there.
    Left,
    /// The same, as the node itself says; what it has not handled.
    Moved(Vec<u8>),
    /// Its node cannot be reached.
    Lost,
}

/// A session at another node while it runs.
pub(crate) struct Link<'a> {
    pub(crate) channel: &'a Channel,
    pub(crate) track: Mutex<Track>,
    /// Told when nothing more is to be sent to it.
    pub(crate) stop: Notify,
    /// The client sends no more.
    pub(crate) ended: AtomicBool,
    /// Whether the last `ReadyForQuery` said so.
    pub(crate) idle: AtomicBool,
}

impl Link<'_> {
    /// Sends on what the client says, until it has gone or the session is to go on elsewhere:
    /// `there` tells whether the node at the other end still serves its data.
    pub(crate) async fn up(
        &self,
        (input, held): (&mut Vec<u8>, &mut Option<Held>),
        from: &mut (impl AsyncRead + Unpin),
        there: impl Fn() -> bool,
    ) -> io::Result<End> {
        // Apart from `input`, which holds only what was not sent, however this ends.
        let mut sending = Vec::new();
        loop {
            if input.is_empty() {
                let n = tokio::select! {
                    biased;
                    () = self.stop.notified() => break,
                    n = fill(input, from) => n?,
                };
                if n == 0 {
                    if lock(&self.track).is_settled() {
                        return Ok(End::Over);
                    }
                    // It may still read the answers to what it sent.
                    self.ended.store(true, Relaxed);
                    break;
                }
            }
            {
                let mut track = lock(&self.track);
                // Sent to a node that is no more, it would fail once that is noticed.
                if self.idle.load(Relaxed) && track.is_fresh() && !there() {
                    return Ok(End::Left);
                }
                track.sent(input);
            }
            std::mem::swap(input, &mut sending);
            if self.channel.send(&sending).await.is_err() {
                // The other direction learns it too, after what still came.
                return std::future::pending().await;
            }
            *held = None;
            sending.clear();
            sending.shrink_to(IDLE_BUFFER);
        }
        self.channel.finish();
        std::future::pending().await
    }

    /// Passes on what the session says, to its end.
    pub(crate) async fn down(
        &self,
        c: &mut Client,
        to: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<End> {
        loop {
            let Ok(Some(message)) = self.channel.recv(MAX).await else {
                return Ok(End::Lost);
            };
            let (output, state, t) = split(&message)?;
            if t.kind == Kind::Moved {
                return Ok(self.returned(output).await);
            }
            let skipping = t.skipping || t.ready.is_none();
            let skipping = (t.skipping || t.ready.is_some()).then_some(skipping);
            c.kept.note(state, t.ready.is_some())?;
            if !output.is_empty() {
                to.write_all(output).await?;
            }
            // Not before the client has it all: `up` ends this once nothing is under way.
            lock(&self.track).answered(t.settled, skipping);
            c.status = t.ready.unwrap_or(c.status);
            self.idle.store(c.status == TxStatus::Idle, Relaxed);
            if t.kind == Kind::End {
                return Ok(End::Over);
            }
        }
    }

    /// Takes back what the session did not handle: `rest` first, then what was on its way to it.
    pub(crate) async fn returned(&self, rest: &[u8]) -> End {
        let mut rest = rest.to_vec();
        self.stop.notify_one();
        loop {
            match self.channel.recv(MAX).await {
                Ok(Some(more)) => rest.extend_from_slice(&more),
                Ok(None) => return End::Moved(rest),
                Err(_) => return End::Lost,
            }
        }
    }
}

pub(crate) fn malformed() -> io::Error {
    io::Error::other("another node said what no node says")
}

pub(crate) fn split(message: &[u8]) -> io::Result<(&[u8], &[u8], Trailer)> {
    Trailer::split(message).ok_or_else(malformed)
}
