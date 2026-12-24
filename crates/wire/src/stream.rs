//! A client's connection, read and written in the way of where it is served ([`crate::seat`]).

use std::io::{self, Read, Write};
use std::net::TcpStream as Blocking;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::Instant;

use crate::conn::Transport;
use crate::net::Watch;
use crate::out::Out;
use crate::seat::Place;

/// A client is busy if it takes no longer than this to send its next message.
const SOON: Duration = Duration::from_millis(10);
/// Messages that a busy client sends, one soon after the other, before it gets a thread.
const STREAK: u32 = 8;
/// Messages answered without a wait for other than the client, after one with such a wait, before
/// a connection gets a thread.
const CALM: u32 = 64;
/// A thread waits this long for its client's next message before it gives the connection back.
const IDLE: Duration = Duration::from_millis(100);
/// A thread waits this long for a client that does not read its answer before it gives the
/// connection back: it counts as at work meanwhile.
const STALL: Duration = SOON;
/// Bytes read at once by a thread of a connection's own at most.
const AT_ONCE: usize = 64 << 10;

enum Socket {
    Shared(TcpStream),
    Own(Blocking),
    /// Changing from one to the other failed.
    Lost,
}

/// A client's connection, read and written in the way of where it is served.
pub struct Stream {
    socket: Socket,
    rest: Rest,
}

/// What a [`Stream`] is beside its socket: what [`Stream::part`] leaves to make it whole again.
pub struct Rest {
    place: Arc<Place>,
    watch: Arc<Watch>,
    /// Since when it waits for the client.
    since: Option<Instant>,
    streak: u32,
    /// Messages since one whose answer waited for other than the client.
    calm: u32,
    /// The window it was last counted as busy in.
    counted: u64,
}

impl Stream {
    /// `socket`, served by the shared threads until it asks for another at `place`.
    pub(crate) fn new(socket: TcpStream, place: Arc<Place>, watch: Arc<Watch>) -> Self {
        Stream {
            socket: Socket::Shared(socket),
            rest: Rest {
                place,
                watch,
                since: None,
                streak: 0,
                calm: CALM,
                counted: 0,
            },
        }
    }

    /// Both directions, for the shared threads, and what makes them one again. It has no thread of its
    /// own meanwhile.
    pub fn part(mut self) -> io::Result<(OwnedReadHalf, OwnedWriteHalf, Rest)> {
        self.rest.streak = 0;
        self.rest.place.leave();
        self.turn(false)?;
        match self.socket {
            Socket::Shared(s) => {
                let (from, to) = s.into_split();
                Ok((from, to, self.rest))
            }
            _ => Err(io::ErrorKind::NotConnected.into()),
        }
    }

    /// What [`part`](Self::part) took apart.
    pub fn join(from: OwnedReadHalf, to: OwnedWriteHalf, rest: Rest) -> io::Result<Self> {
        let socket = Socket::Shared(from.reunite(to).map_err(io::Error::other)?);
        Ok(Stream { socket, rest })
    }

    /// Sends `bytes`.
    pub async fn say(&mut self, bytes: &[u8]) -> io::Result<()> {
        if !self.rest.place.own.load(Ordering::Relaxed) {
            // It waited and is a shared thread's now, which must not wait for the client.
            self.turn(false)?;
        }
        let mut left = bytes;
        if let Socket::Own(s) = &mut self.socket {
            left = write(s, left)?;
            if left.is_empty() {
                return Ok(());
            }
            // The client does not read: a task waits for it.
            self.rest.streak = 0;
            self.rest.place.leave();
            self.turn(false)?;
        }
        match &mut self.socket {
            Socket::Shared(s) => s.write_all(left).await,
            _ => Err(io::ErrorKind::NotConnected.into()),
        }
    }

    /// Makes the socket one of the kind that `own` says.
    fn turn(&mut self, own: bool) -> io::Result<()> {
        self.socket = match std::mem::replace(&mut self.socket, Socket::Lost) {
            Socket::Shared(s) if own => {
                let s = s.into_std()?;
                s.set_nonblocking(false)?;
                s.set_read_timeout(Some(IDLE))?;
                s.set_write_timeout(Some(STALL))?;
                Socket::Own(s)
            }
            Socket::Own(s) if !own => {
                s.set_nonblocking(true)?;
                Socket::Shared(TcpStream::from_std(s)?)
            }
            same => same,
        };
        Ok(())
    }

    /// Notes that the client's message came after a wait since `since`.
    fn came(&mut self, since: Instant) {
        let now = Instant::now();
        self.rest.streak = match now - since < SOON {
            true => self.rest.streak.saturating_add(1),
            false => 0,
        };
        self.rest.calm = match self.rest.place.waited.swap(false, Ordering::Relaxed) {
            true => 0,
            false => self.rest.calm.saturating_add(1),
        };
        if self.rest.streak < STREAK || !self.rest.place.may() {
            return;
        }
        let few = self.rest.place.among_few(now, &mut self.rest.counted);
        if self.rest.place.wanted.load(Ordering::Relaxed) {
            if !few || self.rest.calm < CALM {
                self.rest.place.leave();
            }
        } else if few && self.rest.calm >= CALM {
            self.rest.place.ask();
        }
    }

    /// Waits in the read; none if the client is idle.
    fn wait(&mut self, buf: &mut ReadBuf<'_>) -> io::Result<Option<usize>> {
        self.turn(true)?;
        let Socket::Own(s) = &mut self.socket else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        // Of the room for a long message, no more is cleared at a time than may come at once.
        let room = buf.remaining().min(AT_ONCE);
        // The thread is not at work meanwhile.
        (self.rest.watch)(false);
        let read = loop {
            match s.read(buf.initialize_unfilled_to(room)) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        (self.rest.watch)(true);
        match read {
            Ok(n) => Ok(Some(n)),
            Err(e) if is_late(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        if me.rest.place.own.load(Ordering::Relaxed) && me.rest.place.wanted.load(Ordering::Relaxed)
        {
            let since = Instant::now();
            // It never waits here as a task does.
            me.rest.place.reading.store(false, Ordering::Relaxed);
            if let Some(n) = me.wait(buf)? {
                buf.advance(n);
                me.came(since);
                return Poll::Ready(Ok(()));
            }
            me.rest.streak = 0;
            me.rest.place.leave();
        }
        me.turn(false)?;
        let Socket::Shared(s) = &mut me.socket else {
            return Poll::Ready(Err(io::ErrorKind::NotConnected.into()));
        };
        let since = *me.rest.since.get_or_insert_with(Instant::now);
        let read = Pin::new(s).poll_read(cx, buf);
        let reading = &me.rest.place.reading;
        reading.store(read.is_pending(), Ordering::Relaxed);
        ready!(read)?;
        me.rest.since = None;
        me.came(since);
        Poll::Ready(Ok(()))
    }
}

impl Transport for Stream {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        self.say(out.bytes()).await
    }
}

/// Writes `bytes` until the client does not take them for [`STALL`]; what is left of them.
fn write<'a>(s: &mut Blocking, mut bytes: &'a [u8]) -> io::Result<&'a [u8]> {
    while !bytes.is_empty() {
        match s.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if is_late(&e) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(bytes)
}

/// Whether `e` says that a socket's time was over.
fn is_late(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}
