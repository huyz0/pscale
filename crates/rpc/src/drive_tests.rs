//! Who writes, and how much at a time.

use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::task::ready;

use tokio::io::ReadBuf;
use tokio::task::coop::poll_proceed;

use super::*;
use crate::conn::{Bounds, Peer};
use crate::frame::{HEAD, put};

/// A socket that always has something to read, a frame at a time, and room for so many bytes. Like
/// tokio's own it counts against the budget of the task that uses it.
#[derive(Clone, Default)]
struct Socket {
    room: Arc<AtomicUsize>,
    /// The size of each write.
    took: Arc<Mutex<Vec<usize>>>,
    writer: Arc<Mutex<Option<Waker>>>,
}

impl Socket {
    fn with(room: usize) -> Self {
        let s = Self::default();
        s.room.store(room, Ordering::Relaxed);
        s
    }

    fn give(&self, room: usize) {
        self.room.fetch_add(room, Ordering::Relaxed);
        if let Some(w) = self.writer.lock().unwrap().take() {
            w.wake();
        }
    }

    fn took(&self) -> usize {
        self.took.lock().unwrap().iter().sum()
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        ready!(poll_proceed(cx)).made_progress();
        let mut frame = Vec::new();
        put(&mut frame, Kind::Message, 0, b"news");
        buf.put_slice(&frame);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let done = ready!(poll_proceed(cx));
        let n = buf.len().min(self.room.load(Ordering::Relaxed));
        if n == 0 {
            *self.writer.lock().unwrap() = Some(cx.waker().clone());
            return Poll::Pending;
        }
        done.made_progress();
        self.room.fetch_sub(n, Ordering::Relaxed);
        self.took.lock().unwrap().push(n);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Drives a new connection over `s`.
async fn drive(s: &Socket, on: impl Fn(Event) + Send + 'static) -> Arc<Conn> {
    let bounds = Bounds {
        queue: 8 << 20,
        message: 8 << 20,
        channels: 1,
        inbox: 1 << 20,
    };
    let conn = Conn::new(bounds, Peer::SendsMessages, Arc::default(), Arc::default());
    let (driver, s) = (Arc::clone(&conn), s.clone());
    tokio::spawn(async move {
        let silence = Duration::from_secs(60);
        run(&driver, Reader::new(s.clone()), s, silence, on).await
    });
    while conn.writer().is_none() {
        yield_now().await;
    }
    conn
}

/// Runs `f` beside the driver of a connection over `s`, on one thread.
fn driven<F: Future>(s: &Socket, f: impl FnOnce(Arc<Conn>) -> F) -> F::Output {
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_time().build().unwrap();
    rt.block_on(async { f(drive(s, |_| {}).await).await })
}

#[test]
fn who_sends_writes_and_wakes_nobody() {
    let s = Socket::with(1 << 20);
    driven(&s, async |c| {
        assert!(c.message(b"now", false));
        assert_eq!(s.took(), HEAD + 3);
    });
}

/// What a node does with a message may block its thread, a write to the disk, so the runtime takes the
/// other tasks away. Such a driver once asked for ever whether it may write, and nothing else that
/// it had to do was done, after it had read until its task's budget was spent.
#[test]
fn a_driver_that_blocks_and_reads_without_end_writes_too() {
    let s = Socket::with(0);
    let mut rt = tokio::runtime::Builder::new_multi_thread();
    let rt = rt.worker_threads(2).enable_time().build().unwrap();
    let blocks = |_| tokio::task::block_in_place(|| std::thread::sleep(Duration::from_millis(1)));
    let told = rt.block_on(async {
        let c = drive(&s, blocks).await;
        let told = async {
            for n in 1..=50 {
                assert!(c.message(b"now", false));
                while s.took() < n * (HEAD + 3) {
                    s.give(1);
                    yield_now().await;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), told).await
    });
    rt.shutdown_background();
    told.unwrap();
}

/// Who sends a long message writes the beginning, and the driver the rest, in turns.
#[test]
fn a_long_message_does_not_keep_who_sends_it() {
    let s = Socket::with(usize::MAX / 2);
    driven(&s, async |c| {
        assert!(c.message(&vec![0; 4 << 20], false));
        assert_eq!(s.took(), AT_ONCE);
        let mut before = s.took();
        while s.took() < 4 << 20 {
            yield_now().await;
            assert!(s.took() - before <= A_TURN);
            before = s.took();
        }
    });
}

#[test]
fn a_write_that_fails_ends_the_connection() {
    let s = Socket::with(1 << 20);
    driven(&s, async |c| {
        // A writer that takes nothing.
        c.writer().as_mut().unwrap().io = Box::new(tokio::io::duplex(1).0);
        assert!(c.message(b"now", false));
        while c.writer().is_some() {
            yield_now().await;
        }
        assert!(!c.message(b"now", false));
    });
}
