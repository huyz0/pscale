//! What moves a connection's bytes: a loop that reads, one that writes, and one that notices
//! silence.

use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;
use std::{fmt, io};

use bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::Notify;
use tokio::task::{unconstrained, yield_now};
use tokio::time::sleep;

use crate::conn::{Conn, Event};
use crate::frame::{HEAD, Head, Kind, MAX_PAYLOAD};

/// A shorter payload is copied out of the buffer it came in, so that it does not keep all of it.
const COPIED: usize = 16 << 10;
/// Looks at whether the peer lives within the time it is given.
const LOOKS: u32 = 4;
/// What a writer keeps for the next frames.
const KEPT: usize = 256 << 10;
/// The most that who sends something writes itself, so that it is soon back at its own work.
const AT_ONCE: usize = 64 << 10;
/// The most that the driver writes before other tasks get a turn.
const A_TURN: usize = 512 << 10;

/// Reads frames whole.
pub(crate) struct Reader<R> {
    io: R,
    buf: BytesMut,
}

fn malformed(e: crate::Malformed) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(io: R) -> Self {
        Self {
            io,
            buf: BytesMut::new(),
        }
    }

    /// The next frame. Dropped while it waits, it has lost nothing.
    pub async fn next(&mut self) -> io::Result<(Head, Bytes)> {
        loop {
            if let Some(h) = Head::read(&self.buf).map_err(malformed)?
                && self.buf.len() >= HEAD + h.len
            {
                self.buf.advance(HEAD);
                let payload = if h.len <= COPIED {
                    let b = Bytes::copy_from_slice(&self.buf[..h.len]);
                    self.buf.advance(h.len);
                    b
                } else {
                    self.buf.split_to(h.len).freeze()
                };
                return Ok((h, payload));
            }
            self.buf.reserve(HEAD + MAX_PAYLOAD);
            if self.io.read_buf(&mut self.buf).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
}

/// Runs the connection until it breaks, a peer breaks its rules, or it is silent for `silence`;
/// then everyone who waits on it is told. `on` hears of messages and new channels, in order.
pub(crate) async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Send + Unpin + 'static>(
    conn: &Arc<Conn>,
    mut reader: Reader<R>,
    writer: W,
    silence: Duration,
    mut on: impl FnMut(Event),
) -> io::Error {
    let _lose = Lose(conn);
    *conn.writer() = Some(Writer::new(writer, conn));
    let heard = AtomicBool::new(true);
    let read = async {
        loop {
            let (h, payload) = match reader.next().await {
                Ok(f) => f,
                Err(e) => return e,
            };
            heard.store(true, Ordering::Relaxed);
            match conn.receive(h, payload) {
                Ok(Event::None) => {}
                Ok(e) => on(e),
                Err(e) => return malformed(e),
            }
        }
    };
    let watch = async {
        let (mut unheard, mut unwritten) = (0, 0);
        loop {
            sleep(silence / LOOKS).await;
            conn.control(Kind::Alive, &[]);
            let count = |n: &mut u32, moved: bool| {
                *n = if moved { 0 } else { *n + 1 };
                *n >= LOOKS
            };
            let heard = heard.swap(false, Ordering::Relaxed);
            let wrote = (conn.writer().as_mut()).is_some_and(|w| std::mem::take(&mut w.moved));
            // A peer may still speak and yet take nothing.
            let (deaf, dumb) = (count(&mut unwritten, wrote), count(&mut unheard, heard));
            if deaf || dumb {
                return io::ErrorKind::TimedOut.into();
            }
        }
    };
    tokio::select! {
        e = read => e,
        e = write(conn) => e,
        e = watch => e,
        () = conn.stop.notified() => io::ErrorKind::ConnectionReset.into(),
    }
}

/// What a connection's bytes are written with, by whoever has some to send, or by the driver where
/// that one would have to wait: a task that is woken only to write costs more than the write.
pub(crate) struct Writer {
    io: Box<dyn AsyncWrite + Send + Unpin>,
    /// Taken to be written, and how much of it is.
    out: Vec<u8>,
    at: usize,
    /// All of `out` is written, but it may not be on its way.
    unflushed: bool,
    /// Something moved since the driver last looked.
    moved: bool,
    failed: Option<io::Error>,
    /// Wakes the driver, whoever writes.
    driver: Waker,
}

impl fmt::Debug for Writer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Writer({} of {})", self.at, self.out.len())
    }
}

/// Wakes a connection's driver to write.
struct Due(Arc<Notify>);

impl Wake for Due {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }
}

impl Writer {
    fn new(io: impl AsyncWrite + Send + Unpin + 'static, conn: &Conn) -> Self {
        Self {
            io: Box::new(io),
            out: Vec::new(),
            at: 0,
            unflushed: false,
            moved: true,
            failed: None,
            driver: Waker::from(Arc::new(Due(Arc::clone(&conn.write)))),
        }
    }

    /// Writes what waits as far as it goes without waiting, up to about `most` bytes; whether there is
    /// more that would go. The driver is woken once what had to wait goes on.
    fn go(&mut self, conn: &Conn, most: usize) -> bool {
        if self.failed.is_some() {
            return false;
        }
        let driver = self.driver.clone();
        // Not on the budget of the task that happens to write: once that is spent, a socket that is ready
        // says that it is not, and wakes the driver at once, for ever.
        let gone = pin!(unconstrained(poll_fn(|cx| Poll::Ready(
            self.advance(conn, most, cx)
        ))));
        match gone.poll(&mut Context::from_waker(&driver)) {
            Poll::Ready(Ok(more)) => more,
            Poll::Ready(Err(e)) => {
                self.failed = Some(e);
                true
            }
            Poll::Pending => unreachable!("it is always ready"),
        }
    }

    fn advance(&mut self, conn: &Conn, most: usize, cx: &mut Context<'_>) -> io::Result<bool> {
        let mut wrote = 0;
        loop {
            while self.at < self.out.len() {
                if wrote >= most {
                    return Ok(true);
                }
                let end = self.out.len().min(self.at + most);
                match Pin::new(&mut self.io).poll_write(cx, &self.out[self.at..end]) {
                    Poll::Ready(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
                    Poll::Ready(Ok(n)) => (self.at, wrote) = (self.at + n, wrote + n),
                    Poll::Ready(Err(e)) => return Err(e),
                    Poll::Pending => return Ok(false),
                }
                (self.moved, self.unflushed) = (true, true);
            }
            if self.unflushed {
                match Pin::new(&mut self.io).poll_flush(cx) {
                    Poll::Ready(r) => r?,
                    Poll::Pending => return Ok(false),
                }
                self.unflushed = false;
                conn.room.notify_waiters();
            }
            self.at = 0;
            self.out.clear();
            self.out.shrink_to(KEPT);
            self.out = conn.take_out(std::mem::take(&mut self.out));
            if self.out.is_empty() {
                return Ok(false);
            }
        }
    }
}

impl Conn {
    fn writer(&self) -> MutexGuard<'_, Option<Writer>> {
        self.writer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes what waits, unless another does so now or it is much: then the driver looks after it. To
    /// be called without the lock on the connection's state.
    pub(crate) fn write_now(&self) {
        let more = match self.writer.try_lock() {
            Ok(mut w) => w.as_mut().is_none_or(|w| w.go(self, AT_ONCE)),
            Err(_) => true,
        };
        if more {
            self.write.notify_one();
        }
    }
}

/// Writes whatever nobody else could write at once.
async fn write(conn: &Conn) -> io::Error {
    loop {
        let mut more = false;
        if let Some(w) = &mut *conn.writer() {
            more = w.go(conn, A_TURN);
            if let Some(e) = w.failed.take() {
                return e;
            }
        }
        if more {
            yield_now().await;
        } else {
            conn.write.notified().await;
        }
    }
}

/// However the driver ends, a task that is aborted included, nobody waits for ever.
struct Lose<'a>(&'a Conn);

impl Drop for Lose<'_> {
    fn drop(&mut self) {
        self.0.lose();
        *self.0.writer() = None;
    }
}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
