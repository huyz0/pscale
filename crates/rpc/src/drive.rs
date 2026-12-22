//! What moves a connection's bytes: a loop that reads, one that writes, and one that notices
//! silence.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::sleep;

use crate::conn::{Conn, Event};
use crate::frame::{HEAD, Head, Kind, MAX_PAYLOAD};

/// A shorter payload is copied out of the buffer it came in, so that it does not keep all of it.
const COPIED: usize = 16 << 10;
/// Looks at whether the peer lives within the time it is given.
const LOOKS: u32 = 4;
/// What a writer keeps for the next frames.
const KEPT: usize = 256 << 10;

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
pub(crate) async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    conn: &Arc<Conn>,
    mut reader: Reader<R>,
    writer: W,
    silence: Duration,
    mut on: impl FnMut(Event),
) -> io::Error {
    let _lose = Lose(conn);
    let (heard, wrote) = (AtomicBool::new(true), AtomicBool::new(true));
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
            let count = |n: &mut u32, moved: &AtomicBool| {
                *n = if moved.swap(false, Ordering::Relaxed) {
                    0
                } else {
                    *n + 1
                };
                *n >= LOOKS
            };
            // A peer may still speak and yet take nothing.
            let (deaf, dumb) = (count(&mut unwritten, &wrote), count(&mut unheard, &heard));
            if deaf || dumb {
                return io::ErrorKind::TimedOut.into();
            }
        }
    };
    tokio::select! {
        e = read => e,
        e = write(conn, writer, &wrote) => e,
        e = watch => e,
        () = conn.stop.notified() => io::ErrorKind::ConnectionReset.into(),
    }
}

async fn write<W: AsyncWrite + Unpin>(conn: &Conn, mut io: W, wrote: &AtomicBool) -> io::Error {
    let mut spare = Vec::new();
    loop {
        let out = conn.take_out(spare);
        if out.is_empty() {
            spare = out;
            conn.write.notified().await;
            continue;
        }
        let mut rest = &out[..];
        while !rest.is_empty() {
            match io.write(rest).await {
                Ok(0) => return io::ErrorKind::WriteZero.into(),
                Ok(n) => rest = &rest[n..],
                Err(e) => return e,
            }
            wrote.store(true, Ordering::Relaxed);
        }
        if let Err(e) = io.flush().await {
            return e;
        }
        conn.room.notify_waiters();
        spare = out;
        spare.clear();
        spare.shrink_to(KEPT);
    }
}

/// However the driver ends, a task that is aborted included, nobody waits for ever.
struct Lose<'a>(&'a Conn);

impl Drop for Lose<'_> {
    fn drop(&mut self) {
        self.0.lose();
    }
}
