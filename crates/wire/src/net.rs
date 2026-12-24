//! The Tokio listener: one task per connection, each running a
//! [`Connection`] over its socket, and the table `CancelRequest` looks up.
//! The one file of this crate that spawns tasks and reads the module's DRBG
//! (`scripts/nondeterminism-files.txt`): everything it drives is sans-I/O.

use std::collections::BTreeMap;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_crypto::SecureRandom;
use pscale_crypto::module::ModuleRandom;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::{TcpListener, TcpStream};

use crate::budget::MemoryBudget;
use crate::conn::{Config, Connection, DEFAULT_MAX_MESSAGE, Flow, IDLE_BUFFER};
use crate::engine::{CancelFlag, Service};
use crate::seat::{Seats, seat};
use crate::stream::Stream;

/// How long the listener waits after a failed accept.
pub const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// A source of accepted connections: the listener, or a test's stand-in.
trait Accept {
    async fn accept(&mut self) -> io::Result<TcpStream>;
}

impl Accept for TcpListener {
    async fn accept(&mut self) -> io::Result<TcpStream> {
        TcpListener::accept(self).await.map(|(stream, _)| stream)
    }
}

/// Serves each connection that `listener` takes as `serve` says, for as long as the task runs, each as a
/// task or, while it is busy, on a thread of its own if `seats` has one. `watch` is told of the threads
/// that run them.
pub async fn listen<F>(
    mut listener: TcpListener,
    seats: Arc<Seats>,
    watch: Arc<Watch>,
    serve: impl Fn(Stream) -> F,
) where
    F: Future<Output = io::Result<()>> + Send + 'static,
{
    accept_all(&mut listener, &seats, &watch, serve).await;
}

async fn accept_all<F>(
    listener: &mut impl Accept,
    seats: &Arc<Seats>,
    watch: &Arc<Watch>,
    serve: impl Fn(Stream) -> F,
) where
    F: Future<Output = io::Result<()>> + Send + 'static,
{
    each(listener, |stream: TcpStream| {
        if stream.set_nodelay(true).is_ok() {
            seat(stream, Arc::clone(seats), Arc::clone(watch), |stream| {
                let (work, watch) = (serve(stream), Arc::clone(watch));
                // A connection's I/O error ends that connection only.
                async move { drop(watched(&*watch, work).await) }
            });
        }
    })
    .await;
}

/// A failed accept (out of descriptors, a connection reset before it was
/// taken) ends nothing: the loop waits [`ACCEPT_BACKOFF`] and goes on, as
/// the postmaster does.
async fn each(listener: &mut impl Accept, serve: impl Fn(TcpStream)) {
    loop {
        match listener.accept().await {
            Ok(stream) => serve(stream),
            Err(_) => tokio::time::sleep(ACCEPT_BACKOFF).await,
        }
    }
}

/// Told true when a thread begins to run a connection, and false when it
/// stops: at the connection's end, or while it waits.
pub type Watch = dyn Fn(bool) + Send + Sync;

/// A thread at work, until dropped.
struct Turn<'a>(&'a Watch);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        (self.0)(false);
    }
}

/// Runs `work` and tells `watch` when a thread is at it.
pub async fn watched<T>(watch: &Watch, work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    poll_fn(|cx| {
        watch(true);
        let _turn = Turn(watch);
        work.as_mut().poll(cx)
    })
    .await
}

/// Reads what there is from `from` to the end of `input`; 0 once nothing more comes.
pub async fn fill(input: &mut Vec<u8>, from: &mut (impl AsyncRead + Unpin)) -> io::Result<usize> {
    // Room for the read, grown exactly: half an idle buffer free in an
    // idle-sized buffer; a large message's buffer, which already holds its
    // own length, only once full, as growing it again would copy it uncharged.
    let spare = input.capacity() - input.len();
    if spare == 0 || (spare < IDLE_BUFFER / 2 && input.capacity() <= IDLE_BUFFER) {
        input.reserve_exact(IDLE_BUFFER / 2);
    }
    from.read_buf(input).await
}

type Cancels = Arc<Mutex<BTreeMap<u32, (u32, CancelFlag)>>>;

/// Serves Postgres clients for one [`Service`].
pub struct Server<S: Service> {
    svc: Arc<S>,
    cancels: Cancels,
    next_pid: Arc<AtomicU32>,
    max_message_bytes: usize,
    budget: Arc<MemoryBudget>,
    watch: Arc<Watch>,
    seats: Arc<Seats>,
}

/// The default node budget for messages beyond the idle buffer: 1 GiB (OQ-51).
pub const DEFAULT_MESSAGE_BUDGET: usize = 1 << 30;

// The default budget admits at least one message of the largest size.
const _: () = assert!(DEFAULT_MESSAGE_BUDGET >= DEFAULT_MAX_MESSAGE);

impl<S: Service> Clone for Server<S> {
    fn clone(&self) -> Self {
        Self {
            svc: Arc::clone(&self.svc),
            cancels: Arc::clone(&self.cancels),
            next_pid: Arc::clone(&self.next_pid),
            max_message_bytes: self.max_message_bytes,
            budget: Arc::clone(&self.budget),
            watch: Arc::clone(&self.watch),
            seats: Arc::clone(&self.seats),
        }
    }
}

impl<S: Service> Server<S> {
    /// A server for `svc` with the default message bound.
    pub fn new(svc: S) -> Self {
        Self::with_max_message(svc, DEFAULT_MAX_MESSAGE)
    }

    /// The same for one that others use too.
    pub fn shared(svc: Arc<S>) -> Self {
        Self::over(svc, DEFAULT_MAX_MESSAGE)
    }

    /// A server whose connections refuse messages over `max_message_bytes`.
    pub fn with_max_message(svc: S, max_message_bytes: usize) -> Self {
        Self::over(Arc::new(svc), max_message_bytes)
    }

    fn over(svc: Arc<S>, max_message_bytes: usize) -> Self {
        Self {
            svc,
            cancels: Arc::default(),
            next_pid: Arc::new(AtomicU32::new(1)),
            max_message_bytes,
            budget: Arc::new(MemoryBudget::new(DEFAULT_MESSAGE_BUDGET)),
            watch: Arc::new(|_| ()),
            seats: Arc::new(Seats::new(0, 0)),
        }
    }

    /// The same server, its connections together holding at most `bytes`
    /// of message bodies beyond their idle buffers.
    #[must_use]
    pub fn with_message_budget(mut self, bytes: usize) -> Self {
        self.budget = Arc::new(MemoryBudget::new(bytes));
        self
    }

    /// The same server, which tells `watch` of the threads that run its
    /// connections.
    #[must_use]
    pub fn with_watch(mut self, watch: Arc<Watch>) -> Self {
        self.watch = watch;
        self
    }

    /// The same server, whose busy connections have a thread of their own while `seats` has one.
    #[must_use]
    pub fn with_own_threads(mut self, seats: Arc<Seats>) -> Self {
        self.seats = seats;
        self
    }

    /// The connections that have a thread of their own now.
    pub fn own_threads(&self) -> usize {
        self.seats.taken()
    }

    /// Sessions that have a process id and have not ended.
    pub fn sessions(&self) -> usize {
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Accepts connections for as long as the task runs, one task each.
    pub async fn run(self, mut listener: TcpListener) {
        self.accept_loop(&mut listener).await;
    }

    async fn accept_loop(&self, listener: &mut impl Accept) {
        let serve = |stream| {
            let server = self.clone();
            async move { server.serve(stream).await }
        };
        accept_all(listener, &self.seats, &self.watch, serve).await;
    }

    /// Runs one connection to its end.
    async fn serve(&self, mut stream: Stream) -> io::Result<()> {
        let mut rng = ModuleRandom::new();
        let mut key = [0u8; 4];
        rng.fill(&mut key)
            .map_err(|_| io::Error::other("no randomness for the cancel key"))?;
        let key = u32::from_be_bytes(key);
        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        let flag = CancelFlag::new();
        let config = Config {
            max_message_bytes: self.max_message_bytes,
            pid,
            key,
        };
        let mut conn: Connection<S> =
            Connection::new(config, flag.clone()).with_budget(Arc::clone(&self.budget));
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pid, (key, flag));
        let result = self.drive(&mut conn, &mut stream, &mut rng).await;
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&pid);
        result
    }

    async fn drive(
        &self,
        conn: &mut Connection<S>,
        stream: &mut Stream,
        rng: &mut ModuleRandom,
    ) -> io::Result<()> {
        loop {
            if fill(conn.input(), stream).await? == 0 {
                return Ok(());
            }
            match conn.process(&self.svc, rng, stream).await? {
                Flow::Continue => {}
                // It is not movable, so it has begun the session itself and keeps it.
                Flow::Close | Flow::Authenticated | Flow::Moved => return Ok(()),
                Flow::Cancel { pid, key } => {
                    let cancels = self.cancels.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some((k, flag)) = cancels.get(&pid)
                        && *k == key
                    {
                        flag.cancel();
                    }
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::ConstService;

    /// Fails its first accepts, as a listener out of descriptors does.
    struct Flaky(TcpListener, Arc<AtomicU32>);

    impl Accept for Flaky {
        async fn accept(&mut self) -> io::Result<TcpStream> {
            if self.1.load(Ordering::Relaxed) > 0 {
                self.1.fetch_sub(1, Ordering::Relaxed);
                return Err(io::Error::from_raw_os_error(24)); // EMFILE
            }
            Accept::accept(&mut self.0).await
        }
    }

    #[test]
    fn failed_accepts_do_not_stop_the_listener() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = Server::new(ConstService::default());
            let failures = Arc::new(AtomicU32::new(3));
            let accepting = {
                let (server, failures) = (server.clone(), Arc::clone(&failures));
                tokio::spawn(
                    async move { server.accept_loop(&mut Flaky(listener, failures)).await },
                )
            };
            let mut client = TcpStream::connect(addr).await.unwrap();
            // An SSLRequest gets its one-byte 'N' once the connection is accepted.
            tokio::io::AsyncWriteExt::write_all(&mut client, &[0, 0, 0, 8, 4, 0xd2, 0x16, 0x2f])
                .await
                .unwrap();
            let mut byte = [0u8; 1];
            tokio::time::timeout(Duration::from_secs(10), client.read_exact(&mut byte))
                .await
                .expect("the listener stopped accepting")
                .unwrap();
            assert_eq!(&byte, b"N");
            assert_eq!(
                failures.load(Ordering::Relaxed),
                0,
                "every failure was seen first"
            );
            accepting.abort();
        });
    }

    #[test]
    fn the_default_budget_admits_a_largest_message() {
        let server = Server::new(ConstService::default());
        assert_eq!(server.budget.left(), DEFAULT_MESSAGE_BUDGET);
        let server = server.with_message_budget(5);
        assert_eq!(server.budget.left(), 5);
    }
}
