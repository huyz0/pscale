//! One connection's state, shared by its channels and by the task that drives it: what waits to be
//! written, and for each channel what came in and how much may still go out.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use bytes::Bytes;
use tokio::sync::Notify;

use crate::Malformed;
use crate::drive::Writer;
use crate::frame::{HEAD, Head, Kind, MAX_PAYLOAD, put, put_message};
use crate::held::{Held, Together};

/// What one side of a channel may send before the other took some of it. Every frame counts with
/// its head, so that empty ones are not free.
pub(crate) const WINDOW: usize = 256 << 10;
/// What channels may have waiting to be written, all together, before they wait.
const OUT: usize = 4 << 20;
/// Only frames without a payload, which nothing else holds back, bring it to this.
const CONTROL: usize = 2 * OUT;

/// What the peer does on a connection; this side does the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Peer {
    /// It answers on the channels opened here, if any.
    Answers,
    /// It sends messages.
    SendsMessages,
    /// It opens channels.
    OpensChannels,
}

/// Bounds of a connection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    /// Bytes that may wait to be written when a message is added; more are dropped.
    pub queue: usize,
    /// The longest message outside a channel.
    pub message: usize,
    /// Channels the peer may have open, on all its connections.
    pub channels: usize,
    /// Bytes that came in on all channels of all its connections and nobody took.
    pub inbox: usize,
}

/// One side of a channel.
#[derive(Debug, Default)]
struct Chan {
    /// What came in: the payload of a frame, and whether it ends a message.
    inbox: VecDeque<(Bytes, bool)>,
    /// The parts of a message whose end is not there yet, already taken from the inbox.
    partial: Vec<u8>,
    /// Bytes the peer may still send.
    window: usize,
    /// Bytes taken that the peer was not told of.
    owed: usize,
    /// Bytes this side may still send.
    credit: usize,
    /// The peer says no more.
    ended: bool,
    /// This side says no more.
    finished: bool,
    /// The peer has let go of it.
    reset: bool,
    /// Tells whoever waits on the channel that something above changed.
    news: Arc<Notify>,
}

#[derive(Debug, Default)]
struct Inner {
    out: Vec<u8>,
    /// Bytes the driver took to write and has not finished.
    writing: usize,
    channels: BTreeMap<u32, Chan>,
    /// The last channel opened here.
    last: u32,
    /// How many channels, and bytes in all inboxes.
    held: Held,
    /// Of a message outside a channel.
    partial: Vec<u8>,
    lost: bool,
}

/// What the driver is to do with a frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    None,
    /// A message outside any channel.
    Message(Bytes),
    /// The peer opened this channel.
    Opened(u32),
}

/// Why a channel gives nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gone {
    Lost,
    TooLong,
}

/// What a look at a channel found.
pub(crate) enum Look<T> {
    Is(T),
    /// Ask again after this.
    Wait(Arc<Notify>),
}

#[derive(Debug)]
pub(crate) struct Conn {
    inner: Mutex<Inner>,
    /// What the bytes are written with while the connection is driven. Taken before `inner`.
    pub writer: Mutex<Option<Writer>>,
    bounds: Bounds,
    peer: Peer,
    /// The driver is to stop.
    pub stop: Notify,
    /// There is something to write.
    pub write: Arc<Notify>,
    /// What waited has been written.
    pub room: Arc<Notify>,
    /// Set when a frame waits for the next one or for [`Conn::push`], on any connection of the node.
    late: Arc<AtomicBool>,
    /// [`Channel::note`](crate::Channel::note).
    pub note: OnceLock<u32>,
}

impl Conn {
    /// `held` is what the peer's connections hold; `late` is set when a [`Conn::push`] is due.
    pub fn new(
        bounds: Bounds,
        peer: Peer,
        held: Arc<Together>,
        late: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let inner = Inner {
            held: Held::new(held),
            ..Inner::default()
        };
        Arc::new(Self {
            inner: Mutex::new(inner),
            writer: Mutex::default(),
            bounds,
            peer,
            stop: Notify::new(),
            write: Arc::default(),
            room: Arc::default(),
            late,
            note: OnceLock::new(),
        })
    }

    /// Something was queued: it goes out now, or along with what does next. Now is without the lock
    /// on `inner`.
    fn queued(&self, later: bool) {
        if later {
            self.late.store(true, Ordering::Release);
        } else {
            self.write_now();
        }
    }

    /// Sends what waits for something to go along with.
    pub fn push(&self) {
        if !self.lock().out.is_empty() {
            self.write.notify_one();
        }
    }

    /// Nothing under the lock can leave it half changed: it only moves bytes.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a message outside any channel; false if the connection is gone or what waits is over
    /// the bound. One alone may be over it. One for `later` does not wake the driver.
    pub fn message(&self, msg: &[u8], later: bool) -> bool {
        let mut g = self.lock();
        let waits = g.out.len() + g.writing;
        if g.lost || msg.len() > self.bounds.message {
            return false;
        }
        if waits > 0 && waits + msg.len() > self.bounds.queue {
            return false;
        }
        put_message(&mut g.out, Kind::MessagePart, Kind::Message, 0, msg);
        drop(g);
        self.queued(later);
        true
    }

    /// A frame that belongs to no channel.
    pub fn control(&self, kind: Kind, payload: &[u8]) {
        put(&mut self.lock().out, kind, 0, payload);
        self.write.notify_one();
    }

    /// Opens a channel; none if the connection is gone or too many are open. The peer hears of it with
    /// the next frame.
    pub fn open(&self) -> Option<u32> {
        let mut g = self.lock();
        let g = &mut *g;
        if g.lost || g.out.len() >= CONTROL || !g.held.open(self.bounds.channels) {
            return None;
        }
        // After four billion, numbers come again: past those still open.
        loop {
            g.last = g.last.wrapping_add(1);
            if !g.channels.contains_key(&g.last) {
                break;
            }
        }
        g.channels.insert(g.last, Chan::new());
        put(&mut g.out, Kind::Open, g.last, &[]);
        // Something is said on it next.
        self.queued(true);
        Some(g.last)
    }

    /// Takes what waits to be written, giving `spare`'s memory for what comes next.
    pub fn take_out(&self, spare: Vec<u8>) -> Vec<u8> {
        let mut g = self.lock();
        g.writing = g.out.len();
        std::mem::replace(&mut g.out, spare)
    }

    /// The connection is gone: whoever waits is told.
    pub fn lose(&self) {
        let mut g = self.lock();
        g.lost = true;
        g.out = Vec::new();
        g.partial = Vec::new();
        g.channels.values().for_each(|c| c.news.notify_waiters());
        drop(g);
        self.room.notify_waiters();
    }

    /// Takes in a frame from the peer.
    pub fn receive(&self, h: Head, payload: Bytes) -> Result<Event, Malformed> {
        let unexpected = Malformed::Unexpected(h.kind as u8);
        let empty = payload.is_empty().then_some(()).ok_or(unexpected);
        let mut g = self.lock();
        let g = &mut *g;
        match h.kind {
            Kind::Greeting | Kind::Refused => return Err(unexpected),
            Kind::Alive => return empty.map(|()| Event::None),
            Kind::MessagePart | Kind::Message => {
                if self.peer != Peer::SendsMessages {
                    return Err(unexpected);
                }
                if g.partial.len() + payload.len() > self.bounds.message {
                    return Err(Malformed::TooLong);
                }
                if h.kind == Kind::MessagePart {
                    g.partial.extend_from_slice(&payload);
                    return Ok(Event::None);
                }
                if g.partial.is_empty() {
                    return Ok(Event::Message(payload));
                }
                let mut whole = std::mem::take(&mut g.partial);
                whole.extend_from_slice(&payload);
                return Ok(Event::Message(whole.into()));
            }
            Kind::Open => {
                if self.peer != Peer::OpensChannels || g.channels.contains_key(&h.channel) {
                    return Err(unexpected);
                }
                empty?;
                // One that asks on and on and does not read the answers.
                if g.out.len() >= CONTROL {
                    return Err(Malformed::TooMany);
                }
                if !g.held.open(self.bounds.channels) {
                    put(&mut g.out, Kind::Reset, h.channel, &[]);
                    self.write.notify_one();
                    return Ok(Event::None);
                }
                g.channels.insert(h.channel, Chan::new());
                return Ok(Event::Opened(h.channel));
            }
            Kind::DataPart | Kind::Data | Kind::End | Kind::Reset | Kind::Credit => {}
        }
        // This side may have let go of it while the frame was on its way.
        let Some(c) = g.channels.get_mut(&h.channel) else {
            return Ok(Event::None);
        };
        match h.kind {
            Kind::End => {
                empty?;
                // What came before may have been dropped: this is no clean end then.
                c.ended |= !c.reset;
            }
            Kind::Reset => {
                empty?;
                c.reset = true;
                // Whoever finished and then left has said all it had to.
                if !c.ended {
                    g.held.give(c.forget());
                }
            }
            Kind::Credit => {
                let more = payload[..].try_into().map_err(|_| unexpected)?;
                c.credit = c.credit.saturating_add(u32::from_be_bytes(more) as usize);
            }
            _ => {
                let cost = HEAD + payload.len();
                if c.ended {
                    return Err(unexpected);
                }
                c.window = c.window.checked_sub(cost).ok_or(Malformed::OverCredit)?;
                if c.reset {
                    return Ok(Event::None);
                }
                c.inbox.push_back((payload, h.kind == Kind::Data));
                if !g.held.take(cost, self.bounds.inbox) {
                    // Whoever fills it last is refused; the others go on.
                    c.reset = true;
                    g.held.give(c.forget());
                    put(&mut g.out, Kind::Reset, h.channel, &[]);
                    self.write.notify_one();
                }
            }
        }
        c.news.notify_waiters();
        Ok(Event::None)
    }

    /// Sends as much of `msg` as credit and room allow, from `sent` on; `Is(true)` once all is.
    pub fn send(&self, id: u32, msg: &[u8], sent: &mut usize) -> Result<Look<()>, Gone> {
        let mut inner = self.lock();
        let g = &mut *inner;
        let c = match g.channels.get_mut(&id) {
            Some(c) if !g.lost && !c.reset && !c.finished => c,
            _ => return Err(Gone::Lost),
        };
        loop {
            let left = msg.len() - *sent;
            if g.out.len() >= OUT {
                return Ok(Look::Wait(Arc::clone(&self.room)));
            }
            let fits = c.credit.saturating_sub(HEAD).min(MAX_PAYLOAD).min(left);
            // Nothing, or a crumb of a large message, is not worth a frame.
            if c.credit < HEAD || fits < left.min(MAX_PAYLOAD / 4) {
                return Ok(Look::Wait(Arc::clone(&c.news)));
            }
            let kind = if fits == left {
                Kind::Data
            } else {
                Kind::DataPart
            };
            put(&mut g.out, kind, id, &msg[*sent..*sent + fits]);
            c.credit -= HEAD + fits;
            *sent += fits;
            if kind == Kind::Data {
                break;
            }
            self.write.notify_one();
        }
        drop(inner);
        self.write_now();
        Ok(Look::Is(()))
    }

    /// The next message, none after the peer's last. `max` bounds its length.
    pub fn recv(&self, id: u32, max: usize) -> Result<Look<Option<Bytes>>, Gone> {
        let mut g = self.lock();
        let g = &mut *g;
        let Some(c) = g.channels.get_mut(&id) else {
            return Err(Gone::Lost);
        };
        while let Some((piece, last)) = c.inbox.pop_front() {
            let cost = HEAD + piece.len();
            g.held.give(cost);
            c.owed += cost;
            if c.owed >= WINDOW / 2 && !c.ended && !g.lost {
                put(&mut g.out, Kind::Credit, id, &(c.owed as u32).to_be_bytes());
                c.window += std::mem::take(&mut c.owed);
                self.write.notify_one();
            }
            if c.partial.len() + piece.len() > max {
                // What follows would be read as the rest of another message.
                (c.reset, c.ended) = (true, false);
                g.held.give(c.forget());
                c.news.notify_waiters();
                put(&mut g.out, Kind::Reset, id, &[]);
                self.write.notify_one();
                return Err(Gone::TooLong);
            }
            if last && c.partial.is_empty() {
                return Ok(Look::Is(Some(piece)));
            }
            c.partial.extend_from_slice(&piece);
            if last {
                return Ok(Look::Is(Some(std::mem::take(&mut c.partial).into())));
            }
        }
        if c.ended {
            // A message without its end is not one.
            return if c.partial.is_empty() {
                Ok(Look::Is(None))
            } else {
                Err(Gone::Lost)
            };
        }
        if c.reset || g.lost {
            return Err(Gone::Lost);
        }
        Ok(Look::Wait(Arc::clone(&c.news)))
    }

    /// Whether the peer let go of the channel, both sides finished or the connection is gone.
    pub fn is_gone(&self, id: u32) -> Look<()> {
        let g = self.lock();
        match g.channels.get(&id) {
            Some(c) if !g.lost && !c.reset && !(c.ended && c.finished) => {
                Look::Wait(Arc::clone(&c.news))
            }
            _ => Look::Is(()),
        }
    }

    /// Whether [`Conn::recv`] has something to take on the channel, or there will be nothing more.
    pub fn has_news(&self, id: u32) -> bool {
        let g = self.lock();
        let c = g.channels.get(&id);
        g.lost || c.is_none_or(|c| !c.inbox.is_empty() || c.ended || c.reset)
    }

    /// This side says no more on the channel.
    pub fn finish(&self, id: u32) {
        let mut g = self.lock();
        let g = &mut *g;
        if let Some(c) = g.channels.get_mut(&id)
            && !g.lost
            && !c.reset
            && !std::mem::replace(&mut c.finished, true)
        {
            c.news.notify_waiters();
            put(&mut g.out, Kind::End, id, &[]);
            self.write.notify_one();
        }
    }

    /// This side lets go of the channel, and says so if the peer may still count on it, perhaps only
    /// `later`.
    pub fn close(&self, id: u32, later: bool) {
        let mut inner = self.lock();
        let g = &mut *inner;
        let Some(mut c) = g.channels.remove(&id) else {
            return;
        };
        g.held.close();
        g.held.give(c.forget());
        // Another of the holder's futures may wait on it.
        c.news.notify_waiters();
        if !g.lost && !c.reset && !(c.ended && c.finished) {
            put(&mut g.out, Kind::Reset, id, &[]);
            drop(inner);
            self.queued(later);
        }
    }
}

impl Chan {
    fn new() -> Self {
        Self {
            window: WINDOW,
            credit: WINDOW,
            ..Self::default()
        }
    }

    /// Drops what came in: how many bytes that was.
    fn forget(&mut self) -> usize {
        self.partial = Vec::new();
        self.inbox.drain(..).map(|(p, _)| HEAD + p.len()).sum()
    }
}

#[cfg(test)]
#[path = "conn_tests.rs"]
mod tests;
