//! Where a connection is served: by the runtime's shared threads, as a task, or, while its client
//! sends one statement after another, by a thread of its own that waits in the socket's read.
//!
//! The kernel wakes such a thread on the core of the client that sent the statement, which goes to
//! sleep there until the answer comes; a shared thread is woken from another thread that watches
//! all sockets, mostly on another core that is asleep. That costs more than a key lookup. A thread
//! for every connection would cost each its stack, and with more busy ones than a few for each core
//! the shared threads do less work for each statement: see [`Seats`]. One that waits for other
//! than its client, as for the log at a commit, stays there too: many are woken there at once.
//!
//! The connection's future is the same in both places. It is moved while it waits, never in the
//! middle of a step.

use std::future::poll_fn;
use std::io::{self, Read, Write};
use std::net::TcpStream as Blocking;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll, ready};
use std::thread::Builder;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::time::Instant;

use crate::conn::Transport;
use crate::net::Watch;
use crate::out::Out;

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

/// Whether a client is busy is counted anew after so many milliseconds.
const WINDOW: u64 = 100;

/// The threads that connections may have of their own: one for every busy one while they are few,
/// none once they are more. A few with threads would only take the cores from the shared ones.
pub(crate) struct Seats {
    most: usize,
    /// Bytes of each one's stack.
    stack: usize,
    taken: AtomicUsize,
    start: Instant,
    /// The window it is, how many were busy in the one before, and how many in this one so far.
    busy: Mutex<(u64, usize, usize)>,
    few: AtomicBool,
    /// To the thread that starts them; none if that could not be started.
    starter: OnceLock<Option<Sender<Start>>>,
}

impl Seats {
    pub(crate) fn new(most: usize, stack: usize) -> Self {
        Seats {
            most,
            stack,
            taken: AtomicUsize::new(0),
            start: Instant::now(),
            busy: Mutex::default(),
            few: AtomicBool::new(true),
            starter: OnceLock::new(),
        }
    }

    /// Counts a connection that is busy at `now` and was last counted in window `last`; whether
    /// they are few.
    fn are_few(&self, now: Instant, last: &mut u64) -> bool {
        // The first window is 1: a connection that was never counted has 0.
        let window = (now - self.start).as_millis() as u64 / WINDOW + 1;
        // Each is counted once in a window, and only then takes the lock.
        if *last == window {
            return self.few.load(Ordering::Relaxed);
        }
        *last = window;
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let (at, before, count) = &mut *busy;
        if *at < window {
            *before = if *at + 1 == window { *count } else { 0 };
            (*at, *count) = (window, 0);
        }
        *count += 1;
        let few = self.most >= *before.max(count);
        self.few.store(few, Ordering::Relaxed);
        few
    }

    pub(crate) fn taken(&self) -> usize {
        self.taken.load(Ordering::Relaxed)
    }

    fn take(&self) -> bool {
        let next = |n| (n < self.most).then_some(n + 1);
        let taken = &self.taken;
        taken
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, next)
            .is_ok()
    }

    fn give_back(&self) {
        self.taken.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What a connection's stream and who runs its future tell each other.
struct Place {
    seats: Arc<Seats>,
    /// The stream asks for a thread of its own.
    wanted: AtomicBool,
    /// It holds one of the seats, from when it asks until it is off the thread.
    held: AtomicBool,
    /// It has one.
    own: AtomicBool,
    /// The stream waits for its client.
    reading: AtomicBool,
    /// The connection waited for something else since the last message.
    waited: AtomicBool,
}

impl Place {
    /// Asks for a thread; not if all seats are taken.
    fn ask(&self) {
        if self.held.load(Ordering::Relaxed) || self.seats.take() {
            self.held.store(true, Ordering::Relaxed);
            self.wanted.store(true, Ordering::Relaxed);
        }
    }

    /// Asks for a shared thread. The seat is free once the connection is there.
    fn leave(&self) {
        self.wanted.store(false, Ordering::Relaxed);
        if !self.own.load(Ordering::Relaxed) {
            self.free();
        }
    }

    fn free(&self) {
        if self.held.swap(false, Ordering::Relaxed) {
            self.seats.give_back();
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.free();
    }
}

enum Socket {
    Shared(TcpStream),
    Own(Blocking),
    /// Changing from one to the other failed.
    Lost,
}

/// A client's connection, read and written in the way of where it is served.
pub(crate) struct Stream {
    socket: Socket,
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
        let (now, seats) = (Instant::now(), &self.place.seats);
        self.streak = match now - since < SOON {
            true => self.streak.saturating_add(1),
            false => 0,
        };
        self.calm = match self.place.waited.swap(false, Ordering::Relaxed) {
            true => 0,
            false => self.calm.saturating_add(1),
        };
        if self.streak < STREAK || seats.most == 0 {
            return;
        }
        let few = seats.are_few(now, &mut self.counted);
        if self.place.wanted.load(Ordering::Relaxed) {
            if !few || self.calm < CALM {
                self.place.leave();
            }
        } else if few && self.calm >= CALM {
            self.place.ask();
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
        (self.watch)(false);
        let read = loop {
            match s.read(buf.initialize_unfilled_to(room)) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        (self.watch)(true);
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
        if me.place.own.load(Ordering::Relaxed) && me.place.wanted.load(Ordering::Relaxed) {
            let since = Instant::now();
            // It never waits here as a task does.
            me.place.reading.store(false, Ordering::Relaxed);
            if let Some(n) = me.wait(buf)? {
                buf.advance(n);
                me.came(since);
                return Poll::Ready(Ok(()));
            }
            me.streak = 0;
            me.place.leave();
        }
        me.turn(false)?;
        let Socket::Shared(s) = &mut me.socket else {
            return Poll::Ready(Err(io::ErrorKind::NotConnected.into()));
        };
        let since = *me.since.get_or_insert_with(Instant::now);
        let read = Pin::new(s).poll_read(cx, buf);
        let reading = &me.place.reading;
        reading.store(read.is_pending(), Ordering::Relaxed);
        ready!(read)?;
        me.since = None;
        me.came(since);
        Poll::Ready(Ok(()))
    }
}

impl Transport for Stream {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        let mut rest = out.bytes();
        if let Socket::Own(s) = &mut self.socket {
            rest = write(s, rest)?;
            if rest.is_empty() {
                return Ok(());
            }
            // The client does not read: a task waits for it.
            self.streak = 0;
            self.place.leave();
            self.turn(false)?;
        }
        match &mut self.socket {
            Socket::Shared(s) => s.write_all(rest).await,
            _ => Err(io::ErrorKind::NotConnected.into()),
        }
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

type Work = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Serves `stream` by what `serve` makes of it, until that ends.
pub(crate) fn seat<F>(
    stream: TcpStream,
    seats: Arc<Seats>,
    watch: Arc<Watch>,
    serve: impl FnOnce(Stream) -> F,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let place = Arc::new(Place {
        seats,
        wanted: AtomicBool::new(false),
        held: AtomicBool::new(false),
        own: AtomicBool::new(false),
        reading: AtomicBool::new(false),
        waited: AtomicBool::new(false),
    });
    let stream = Stream {
        socket: Socket::Shared(stream),
        place: Arc::clone(&place),
        watch,
        since: None,
        streak: 0,
        calm: CALM,
        counted: 0,
    };
    go_on(Box::pin(serve(stream)), place);
}

/// Runs `work` on the shared threads, and on one of its own while it wants that.
fn go_on(work: Work, place: Arc<Place>) {
    let on = Handle::current();
    drop(tokio::spawn(async move {
        if let Some(work) = here(work, &place, false).await {
            alone((on, work, place));
        }
    }));
}

/// A connection to be served on a thread of its own, and the runtime it is of.
type Start = (Handle, Work, Arc<Place>);

/// Has a new thread serve the connection until it wants to go back.
///
/// A thread that does nothing else starts them. The kernel counts how often a thread wakes another
/// one than before, a new thread begins with the count of who started it, and one with a high count
/// is not put beside its client. The runtime's threads have a high one after serving many.
fn alone(start: Start) {
    let seats = Arc::clone(&start.2.seats);
    let starter = seats.starter.get_or_init(|| {
        let (to, from) = channel();
        let thread = Builder::new().name("pscale-seats".into());
        thread.spawn(move || start_all(&from)).ok().map(|_| to)
    });
    match starter {
        Some(to) => {
            if let Err(start) = to.send(start) {
                stay(start.0);
            }
        }
        None => stay(start),
    }
}

/// Starts a thread for each connection sent, until nobody can send one.
fn start_all(from: &Receiver<Start>) {
    while let Ok(start) = from.recv() {
        let thread = Builder::new()
            .name("pscale-own".into())
            .stack_size(start.2.seats.stack);
        // Kept here too, for when there is no thread.
        let start = Arc::new(Mutex::new(Some(start)));
        let given = Arc::clone(&start);
        let run = move || {
            if let Some(start) = take(&given) {
                serve_alone(start);
            }
        };
        if thread.spawn(run).is_err()
            && let Some(start) = take(&start)
        {
            stay(start);
        }
    }
}

fn take(start: &Mutex<Option<Start>>) -> Option<Start> {
    let mut start = start.lock().unwrap_or_else(PoisonError::into_inner);
    start.take()
}

fn serve_alone((on, work, place): Start) {
    let _on = on.enter();
    place.own.store(true, Ordering::Relaxed);
    let work = on.block_on(here(work, &place, true));
    place.own.store(false, Ordering::Relaxed);
    place.free();
    if let Some(work) = work {
        go_on(work, place);
    }
}

/// Serves a connection that no thread could be started for by the shared ones. It asks for one again
/// no sooner than one that waited.
fn stay((on, work, place): Start) {
    let _on = on.enter();
    place.waited.store(true, Ordering::Relaxed);
    place.leave();
    go_on(work, place);
}

/// Runs `work` until it ends, or waits and wants to be somewhere else than `own` says.
async fn here(work: Work, place: &Place, own: bool) -> Option<Work> {
    let mut work = Some(work);
    poll_fn(|cx| {
        if let Some(w) = &mut work
            && w.as_mut().poll(cx).is_ready()
        {
            work = None;
            return Poll::Ready(());
        }
        if !place.reading.load(Ordering::Relaxed) {
            place.waited.store(true, Ordering::Relaxed);
            // Others may have the seat meanwhile.
            place.leave();
        }
        match place.wanted.load(Ordering::Relaxed) == own {
            true => Poll::Pending,
            false => Poll::Ready(()),
        }
    })
    .await;
    work
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busy_are_few_until_more_than_the_most_come_in_a_window() {
        let seats = Seats::new(2, 0);
        let at = |ms| seats.start + Duration::from_millis(ms);
        let (mut a, mut b, mut c) = (0, 0, 0);
        assert!(seats.are_few(at(0), &mut a) && seats.are_few(at(1), &mut b));
        // Again in the same window: counted once.
        assert!(seats.are_few(at(2), &mut a) && seats.are_few(at(3), &mut b));
        assert!(!seats.are_few(at(99), &mut c));
        assert!(!seats.are_few(at(99), &mut a), "known to the others too");
        // The window before counts until this one is over.
        assert!(!seats.are_few(at(100), &mut a) && !seats.are_few(at(150), &mut b));
        assert!(seats.are_few(at(200), &mut a) && seats.are_few(at(201), &mut b));
        assert!(!seats.are_few(at(202), &mut c));
        // After a window without anybody nothing is known.
        assert!(seats.are_few(at(400), &mut a));
    }
}
