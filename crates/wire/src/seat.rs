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
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::Poll;
use std::thread::Builder;

use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::time::Instant;

use crate::net::Watch;
use crate::stream::Stream;

/// Whether a client is busy is counted anew after so many milliseconds.
const WINDOW: u64 = 100;

/// The threads that connections may have of their own: one for every busy one while they are few,
/// none once they are more. A few with threads would only take the cores from the shared ones.
///
/// How many are few depends on where the clients are. One on this machine shares its cores: it sleeps
/// while its statement runs, so its own thread runs in its place, however many there are.
pub struct Seats {
    most: usize,
    /// The same for clients on this machine.
    near: usize,
    /// Bytes of each one's stack.
    stack: usize,
    taken: AtomicUsize,
    start: Instant,
    /// The window it is, how many were busy in the one before, and how many in this one so far.
    busy: Mutex<(u64, usize, usize)>,
    /// The busy ones as last counted.
    seen: AtomicUsize,
    /// To the thread that starts them; none if that could not be started.
    starter: OnceLock<Option<Sender<Start>>>,
}

impl Seats {
    /// Threads for as many as `most` busy connections, with `stack` bytes for each one's stack.
    pub fn new(most: usize, stack: usize) -> Self {
        Seats {
            most,
            near: most,
            stack,
            taken: AtomicUsize::new(0),
            start: Instant::now(),
            busy: Mutex::default(),
            seen: AtomicUsize::new(0),
            starter: OnceLock::new(),
        }
    }

    /// Up to `near` for clients on this machine.
    pub fn with_near(mut self, near: usize) -> Self {
        self.near = near;
        self
    }

    /// As many busy connections as are few, for one whose client is on this machine if `near`.
    fn most(&self, near: bool) -> usize {
        if near { self.near } else { self.most }
    }

    /// Counts a connection that is busy at `now` and was last counted in window `last`; how many
    /// are.
    fn count(&self, now: Instant, last: &mut u64) -> usize {
        // The first window is 1: a connection that was never counted has 0.
        let window = (now - self.start).as_millis() as u64 / WINDOW + 1;
        // Each is counted once in a window, and only then takes the lock.
        if *last == window {
            return self.seen.load(Ordering::Relaxed);
        }
        *last = window;
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let (at, before, count) = &mut *busy;
        if *at < window {
            *before = if *at + 1 == window { *count } else { 0 };
            (*at, *count) = (window, 0);
        }
        *count += 1;
        let seen = *before.max(count);
        self.seen.store(seen, Ordering::Relaxed);
        seen
    }

    /// The connections that have a thread of their own now.
    pub fn taken(&self) -> usize {
        self.taken.load(Ordering::Relaxed)
    }

    fn take(&self, most: usize) -> bool {
        let next = |n| (n < most).then_some(n + 1);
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
pub(crate) struct Place {
    seats: Arc<Seats>,
    /// As many busy connections as are few for this one's client.
    most: usize,
    /// The stream asks for a thread of its own.
    pub(crate) wanted: AtomicBool,
    /// It holds one of the seats, from when it asks until it is off the thread.
    held: AtomicBool,
    /// It has one.
    pub(crate) own: AtomicBool,
    /// The stream waits for its client.
    pub(crate) reading: AtomicBool,
    /// The connection waited for something else since the last message.
    pub(crate) waited: AtomicBool,
}

impl Place {
    /// Whether it may have a thread at all.
    pub(crate) fn may(&self) -> bool {
        self.most > 0
    }

    /// Counts it as busy at `now`, last counted in window `last`; whether the busy are few.
    pub(crate) fn among_few(&self, now: Instant, last: &mut u64) -> bool {
        self.seats.count(now, last) <= self.most
    }

    /// Asks for a thread; not if all seats are taken.
    pub(crate) fn ask(&self) {
        if self.held.load(Ordering::Relaxed) || self.seats.take(self.most) {
            self.held.store(true, Ordering::Relaxed);
            self.wanted.store(true, Ordering::Relaxed);
        }
    }

    /// Asks for a shared thread. The seat is free once the connection is there.
    pub(crate) fn leave(&self) {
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
        most: seats.most(is_near(&stream)),
        seats,
        wanted: AtomicBool::new(false),
        held: AtomicBool::new(false),
        own: AtomicBool::new(false),
        reading: AtomicBool::new(false),
        waited: AtomicBool::new(false),
    });
    let stream = Stream::new(stream, Arc::clone(&place), watch);
    go_on(Box::pin(serve(stream)), place);
}

/// Whether the client of `stream` is on this machine.
fn is_near(stream: &TcpStream) -> bool {
    match (stream.peer_addr(), stream.local_addr()) {
        (Ok(peer), Ok(local)) => peer.ip() == local.ip(),
        _ => false,
    }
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
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_busy_are_few_until_more_than_the_most_come_in_a_window() {
        let seats = Seats::new(2, 0);
        let at = |ms| seats.start + Duration::from_millis(ms);
        let few = |ms, last: &mut u64| seats.count(at(ms), last) <= seats.most(false);
        let (mut a, mut b, mut c) = (0, 0, 0);
        assert!(few(0, &mut a) && few(1, &mut b));
        // Again in the same window: counted once.
        assert!(few(2, &mut a) && few(3, &mut b));
        assert!(!few(99, &mut c));
        assert!(!few(99, &mut a), "known to the others too");
        // The window before counts until this one is over.
        assert!(!few(100, &mut a) && !few(150, &mut b));
        assert!(few(200, &mut a) && few(201, &mut b));
        assert!(!few(202, &mut c));
        // After a window without anybody nothing is known.
        assert!(few(400, &mut a));
    }

    #[test]
    fn more_are_few_for_a_client_on_this_machine() {
        let seats = Seats::new(1, 0).with_near(3);
        assert_eq!((seats.most(false), seats.most(true)), (1, 3));
        assert!(seats.take(1) && !seats.take(1), "one for those elsewhere");
        assert!(seats.take(3) && seats.take(3) && !seats.take(3));
    }
}
